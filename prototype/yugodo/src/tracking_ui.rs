//! The body (webcam / video / VMC) and face (VMC / iFacialMocap / RhyLive /
//! OpenSeeFace / recording) cards.
//!
//! Settings that belong to the workspace (weights, upper body only, mirror,
//! smoothing) are parameters of the row's `source.live` workflow node, so
//! they are saved and undone like every other card. Which camera, file or
//! phone is used is chosen here each time and started with a button: no
//! camera opens and no port is bound until then.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use egui::{RichText, Ui};
use serde_json::Value;

use crate::animate;
use crate::i18n::Strings;
use crate::tracking::{
    BodySource, FaceSource, Listen, OPENSEEFACE_PORT, RHYLIVE_PORT, Request, SourceStatus, Status, VMC_PORT, param,
};
use crate::ui::{Action, Shell, card, field, flow_bool_or, flow_f64, note, switch};

/// What the cards remember between frames (not saved).
#[derive(Clone, Debug, Default)]
pub struct CardState {
    rows: BTreeMap<usize, RowState>,
    /// The iPhone pairing QR code (the same picture for every row).
    qr_texture: Option<PreviewTexture>,
    /// This PC's networks for the pairing panel, and when they were read.
    networks: Option<(std::time::Instant, Vec<(Ipv4Addr, u8)>)>,
}

impl CardState {
    /// Switch row `index`'s face card to the iPhone with no IP typed (finds
    /// the phone by itself): what `POST /api/window/tracking/iphone/pair`
    /// starts, so the card shows the same thing.
    pub fn select_iphone_auto(&mut self, index: usize) {
        let state = self.rows.entry(index).or_default();
        state.face_kind = FACE_KINDS.iter().position(|k| *k == FaceKind::IFacialMocap).unwrap_or(1);
        state.phone_ip.clear();
    }

    /// Switch row `index`'s body card to the webcam source (the "track body
    /// with webcam" suggestion). Only the choice: the camera list is read
    /// when the card shows, and no camera opens before the user starts it.
    pub fn select_webcam(&mut self, index: usize) {
        self.rows.entry(index).or_default().body_kind = 0;
    }

    /// This PC's networks, read again every 5 s while the panel shows.
    pub(crate) fn networks(&mut self) -> Vec<(Ipv4Addr, u8)> {
        let stale = self.networks.as_ref().is_none_or(|(at, _)| at.elapsed() > std::time::Duration::from_secs(5));
        if stale {
            self.networks = Some((std::time::Instant::now(), crate::tracking::lan_networks()));
        }
        self.networks.as_ref().map(|(_, n)| n.clone()).unwrap_or_default()
    }

    pub(crate) fn qr_texture(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.qr_texture
            .get_or_insert_with(|| {
                let qr = crate::phone_pair::Qr::encode(crate::phone_pair::qr_text());
                let (rgba, side) = qr.pixels(1);
                let image = egui::ColorImage::from_rgba_unmultiplied([side, side], &rgba);
                // Nearest filtering keeps the modules sharp at any size.
                PreviewTexture(ctx.load_texture("iphone-pair-qr", image, egui::TextureOptions::NEAREST))
            })
            .0
            .clone()
    }
}

#[derive(Clone, Debug)]
struct RowState {
    /// 0 webcam, 1 video file, 2 VMC.
    body_kind: usize,
    camera: usize,
    video: String,
    vmc_port: String,
    /// Index into [`FACE_KINDS`]; 0 (VMC) by default.
    face_kind: usize,
    face_vmc_port: String,
    phone_ip: String,
    rhylive_port: String,
    openseeface_port: String,
    /// VMC on every interface instead of 127.0.0.1 (one switch for the body
    /// and face cards of this row, so they can share the socket).
    vmc_lan: bool,
    /// This PC's LAN addresses, read when the switch is turned on.
    lan_addresses: Option<Vec<Ipv4Addr>>,
    recording: String,
    cameras_listed: bool,
    /// Picture preview in the body card, and the skeleton drawn over it.
    preview_on: bool,
    skeleton_on: bool,
    /// One texture, reused for every preview frame.
    preview_texture: Option<PreviewTexture>,
    /// `Preview::seq` of what the texture holds.
    preview_seq: u64,
}

impl Default for RowState {
    fn default() -> Self {
        let samples = crate::tracking::body_crate_dir().join("../samples");
        let plain = |p: std::path::PathBuf| crate::settings::plain_path(&p.display().to_string()).replace('\\', "/");
        RowState {
            body_kind: 0,
            camera: 0,
            video: plain(samples.join("bim-pahang/BIM_Pahang.webm")),
            vmc_port: VMC_PORT.to_string(),
            face_kind: 0,
            face_vmc_port: VMC_PORT.to_string(),
            phone_ip: String::new(),
            rhylive_port: RHYLIVE_PORT.to_string(),
            openseeface_port: OPENSEEFACE_PORT.to_string(),
            vmc_lan: false,
            lan_addresses: None,
            recording: plain(samples.join("generated/synthetic-face-30s.txt")),
            cameras_listed: false,
            preview_on: true,
            skeleton_on: true,
            preview_texture: None,
            preview_seq: 0,
        }
    }
}

/// The preview texture (egui's handle has no `Debug`).
#[derive(Clone)]
struct PreviewTexture(egui::TextureHandle);

impl std::fmt::Debug for PreviewTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PreviewTexture({:?})", self.0.size())
    }
}

/// The face sources, in dropdown order (the first is the default).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceKind {
    Vmc,
    IFacialMocap,
    RhyLive,
    OpenSeeFace,
    Recording,
}

pub const FACE_KINDS: [FaceKind; 5] =
    [FaceKind::Vmc, FaceKind::IFacialMocap, FaceKind::RhyLive, FaceKind::OpenSeeFace, FaceKind::Recording];

impl FaceKind {
    pub fn label(self, s: &Strings) -> &'static str {
        match self {
            FaceKind::Vmc => s.track_face_vmc,
            FaceKind::IFacialMocap => s.track_phone,
            FaceKind::RhyLive => s.track_rhylive,
            FaceKind::OpenSeeFace => s.track_openseeface,
            FaceKind::Recording => s.track_recording,
        }
    }
    fn note(self, s: &Strings) -> &'static str {
        match self {
            FaceKind::Vmc => s.track_face_vmc_note,
            FaceKind::IFacialMocap => s.track_face_note,
            FaceKind::RhyLive => s.track_rhylive_note,
            FaceKind::OpenSeeFace => s.track_openseeface_note,
            FaceKind::Recording => s.track_recording_note,
        }
    }
    fn needs_phone(self) -> bool {
        matches!(self, FaceKind::IFacialMocap | FaceKind::RhyLive)
    }
}

fn port(text: &str) -> Option<u16> {
    text.trim().parse::<u16>().ok().filter(|p| *p != 0)
}

impl RowState {
    fn vmc_listen(&self) -> Listen {
        if self.vmc_lan { Listen::LocalNetwork } else { Listen::Loopback }
    }
    fn face_kind(&self) -> FaceKind {
        FACE_KINDS[self.face_kind.min(FACE_KINDS.len() - 1)]
    }
    /// What Connect would start, when the fields are complete.
    fn face_source(&self) -> Option<FaceSource> {
        match self.face_kind() {
            FaceKind::Vmc => port(&self.face_vmc_port).map(|port| FaceSource::Vmc { port, listen: self.vmc_listen() }),
            // No IP typed: find the phone by itself.
            FaceKind::IFacialMocap if self.phone_ip.trim().is_empty() => Some(FaceSource::Phone(None)),
            FaceKind::IFacialMocap => phone_ip(&self.phone_ip).map(|ip| FaceSource::Phone(Some(ip))),
            FaceKind::RhyLive => {
                Some(FaceSource::RhyLive { phone: phone_ip(&self.phone_ip)?, port: port(&self.rhylive_port)? })
            }
            FaceKind::OpenSeeFace => port(&self.openseeface_port).map(|port| FaceSource::OpenSeeFace { port }),
            FaceKind::Recording => {
                (!self.recording.trim().is_empty()).then(|| FaceSource::Recording(self.recording.trim().into()))
            }
        }
    }
}

/// One-line summary for the card header.
fn summary(status: Option<&SourceStatus>, s: &Strings) -> String {
    match status {
        Some(st) if st.error.is_some() => format!("⚠ {}", st.error.as_deref().unwrap_or_default()),
        Some(st) if st.running && st.waiting => s.track_waiting.to_string(),
        Some(st) if st.running => format!("{:.0} fps · {:.0} ms · {:.0}%", st.fps, st.latency_ms, st.confidence * 100.0),
        _ => s.track_off.to_string(),
    }
}

fn status_lines(ui: &mut Ui, status: Option<&SourceStatus>, s: &Strings) {
    let Some(st) = status else { return };
    ui.label(RichText::new(st.label.as_str()).size(11.5));
    if let Some(error) = &st.error {
        ui.label(RichText::new(error.as_str()).size(11.5).color(egui::Color32::from_rgb(230, 110, 90)));
        return;
    }
    if st.running {
        if st.waiting {
            note(ui, s.track_waiting);
        } else {
            note(ui, &format!(
                "{} {:.1} · {} {:.1} ms · {} {:.0}% · {}",
                s.track_fps, st.fps, s.track_latency, st.latency_ms, s.track_confidence, st.confidence * 100.0, st.frames
            ));
        }
    }
}

/// The "listen on local network" switch of a VMC source.
fn lan_switch(ui: &mut Ui, state: &mut RowState, s: &Strings) {
    field(ui, s.track_lan, |ui| switch(ui, &mut state.vmc_lan));
    if state.vmc_lan && state.lan_addresses.is_none() {
        state.lan_addresses = Some(crate::tracking::lan_addresses());
    }
    if !state.vmc_lan {
        state.lan_addresses = None;
    }
}

/// Where to point the sender: this PC's LAN address(es) and the port.
fn lan_addresses_line(ui: &mut Ui, state: &RowState, port: &str, s: &Strings) {
    if !state.vmc_lan {
        return;
    }
    let port = port.trim();
    match state.lan_addresses.as_deref() {
        Some(list) if !list.is_empty() => {
            let shown: Vec<String> = list.iter().map(|ip| format!("{ip}:{port}")).collect();
            ui.label(RichText::new(format!("{} {}", s.track_lan_address, shown.join("  "))).size(12.5).strong());
        }
        _ => note(ui, s.track_lan_unknown),
    }
    note(ui, s.track_lan_note);
}

/// Live VMC diagnostics under the status line.
fn vmc_lines(ui: &mut Ui, status: Option<&SourceStatus>, s: &Strings) {
    let Some(d) = status.and_then(|st| st.vmc.as_ref()) else { return };
    let small = |ui: &mut Ui, text: String| {
        ui.label(RichText::new(text).size(11.0).monospace());
    };
    let since = d.since_last_packet_ms.map_or_else(|| "-".to_string(), |ms| format!("{:.1} s", ms as f32 / 1000.0));
    small(ui, format!(
        "{} · {:.0} pkt/s · {} {} · {} {}",
        d.listening,
        d.packets_per_second,
        s.track_diag_from,
        d.sender.as_deref().unwrap_or("-"),
        s.track_diag_last,
        since
    ));
    let yes_no = |b: bool| if b { "✓" } else { "✗" };
    small(ui, format!(
        "{} {} ({} {}, {} {}) · head {} · eyes {}",
        s.track_diag_names,
        d.blend_names,
        s.track_diag_matched,
        d.matched.len(),
        s.track_diag_unknown,
        d.unknown.len(),
        yes_no(d.head_pose),
        yes_no(d.eye_pose)
    ));
    if !d.unknown.is_empty() {
        let shown: Vec<&str> = d.unknown.iter().take(12).map(String::as_str).collect();
        small(ui, format!("{}: {}", s.track_diag_unknown, shown.join(", ")));
    }
    if !d.recent_addresses.is_empty() {
        let shown: Vec<&str> = d.recent_addresses.iter().rev().take(6).map(String::as_str).collect();
        small(ui, format!("OSC: {}", shown.join(", ")));
    }
    if d.pings > 0 {
        small(ui, format!("VMCFacial ping × {}", d.pings));
    }
}

/// Upper-body pose connections (MediaPipe numbering), as `prototype/body`
/// draws them.
pub(crate) const POSE_LINES: [(usize, usize); 12] =
    [(11, 12), (11, 13), (13, 15), (12, 14), (14, 16), (11, 23), (12, 24), (23, 24), (15, 17), (15, 19), (16, 18), (16, 20)];
/// Hand connections (21 points).
pub(crate) const HAND_LINES: [(usize, usize); 21] = [
    (0, 1), (1, 2), (2, 3), (3, 4), (0, 5), (5, 6), (6, 7), (7, 8), (5, 9), (9, 10), (10, 11),
    (11, 12), (9, 13), (13, 14), (14, 15), (15, 16), (13, 17), (0, 17), (17, 18), (18, 19), (19, 20),
];

/// The camera / video picture of a running body source, with the detected
/// skeleton. Asks the tracking thread for previews only while it is drawn
/// (switched on, card open); frames stay in memory.
fn body_preview(ui: &mut Ui, state: &mut RowState, index: usize, s: &Strings) {
    field(ui, s.track_preview, |ui| switch(ui, &mut state.preview_on));
    if !state.preview_on {
        state.preview_texture = None;
        return;
    }
    field(ui, s.track_skeleton, |ui| switch(ui, &mut state.skeleton_on));
    let slot = crate::tracking::slot(index);
    slot.want_preview();
    let Some(preview) = slot.preview() else {
        note(ui, s.track_waiting);
        return;
    };
    let options = egui::TextureOptions::LINEAR;
    if state.preview_seq != preview.seq || state.preview_texture.is_none() {
        let image =
            egui::ColorImage::from_rgba_unmultiplied([preview.width as usize, preview.height as usize], &preview.rgba);
        match &mut state.preview_texture {
            Some(texture) => texture.0.set(image, options),
            None => {
                state.preview_texture =
                    Some(PreviewTexture(ui.ctx().load_texture(format!("body-preview-{index}"), image, options)))
            }
        }
        state.preview_seq = preview.seq;
    }
    let Some(texture) = &state.preview_texture else { return };
    // Card width, but no taller than 3:4 of it (a square or portrait source
    // gets narrower instead), centred.
    let full = ui.available_width().max(1.0);
    let aspect = preview.width.max(1) as f32 / preview.height.max(1) as f32;
    let height = (full / aspect).min(full * 0.75);
    let (area, _) = ui.allocate_exact_size(egui::vec2(full, height), egui::Sense::hover());
    let rect = egui::Rect::from_center_size(area.center(), egui::vec2(height * aspect, height));
    let painter = ui.painter_at(rect);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(texture.0.id(), rect, uv, egui::Color32::WHITE);
    if !state.skeleton_on {
        return;
    }
    let at = |p: [f32; 2]| rect.min + egui::vec2(p[0] * rect.width(), p[1] * rect.height());
    let point = |points: &[Option<[f32; 2]>], i: usize| points.get(i).copied().flatten().map(at);
    let green = egui::Color32::from_rgb(70, 230, 110);
    for (a, b) in POSE_LINES {
        if let (Some(a), Some(b)) = (point(&preview.pose, a), point(&preview.pose, b)) {
            painter.line_segment([a, b], egui::Stroke::new(2.0, green));
        }
    }
    for p in preview.pose.iter().take(25).flatten() {
        painter.circle_filled(at(*p), 2.2, egui::Color32::from_rgb(255, 80, 70));
    }
    let hand_colors = [egui::Color32::from_rgb(0, 160, 255), egui::Color32::from_rgb(255, 100, 200)];
    for (hand, color) in preview.hands.iter().zip(hand_colors) {
        let Some(hand) = hand else { continue };
        for (a, b) in HAND_LINES {
            if let (Some(a), Some(b)) = (hand.get(a), hand.get(b)) {
                painter.line_segment([at(*a), at(*b)], egui::Stroke::new(1.5, color));
            }
        }
        for p in hand {
            painter.circle_filled(at(*p), 1.6, egui::Color32::WHITE);
        }
    }
}

fn running(status: Option<&SourceStatus>) -> bool {
    status.is_some_and(|st| st.running)
}

/// The body card of character row `index`.
#[allow(clippy::too_many_arguments)]
pub fn body_card(
    ui: &mut Ui,
    shell: &mut Shell,
    row: &str,
    index: usize,
    flow: &mut Value,
    status: Option<&Status>,
    s: &Strings,
    actions: &mut Vec<Action>,
) {
    let node = animate::node_id(animate::LIVE_SOURCE, index);
    let current = status.and_then(|st| st.body.get(&index));
    let cameras: Vec<String> = status.map(|st| st.cameras.clone()).unwrap_or_default();
    let camera_error = status.and_then(|st| st.camera_error.clone());
    let mut weight = flow_f64(flow, &node, param::BODY_WEIGHT, 1.0) as f32;
    let mut upper = flow_bool_or(flow, &node, param::UPPER_BODY, true);
    let mut mirror = flow_bool_or(flow, &node, param::BODY_MIRROR, false);
    let mut smooth = flow_f64(flow, &node, param::SMOOTH, 0.5) as f32;
    let before = (weight, upper, mirror, smooth);
    let value = summary(current, s);
    card(ui, shell, &format!("{row}/body"), "card.body", s.card_body, &value, None, false, |ui, shell| {
        let state = shell.tracking.rows.entry(index).or_default();
        let is_running = running(current);
        ui.add_enabled_ui(!is_running, |ui| {
            field(ui, s.track_source, |ui| {
                egui::ComboBox::from_id_salt(format!("{row}/body/source"))
                    .selected_text([s.track_camera, s.track_video, s.track_vmc][state.body_kind.min(2)])
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut state.body_kind, 0, s.track_camera);
                        ui.selectable_value(&mut state.body_kind, 1, s.track_video);
                        ui.selectable_value(&mut state.body_kind, 2, s.track_vmc)
                    })
                    .response
            });
            match state.body_kind {
                0 => {
                    // Listing does not open a camera.
                    if !state.cameras_listed {
                        state.cameras_listed = true;
                        actions.push(Action::Tracking(Request::ListCameras));
                    }
                    field(ui, s.track_camera, |ui| {
                        let shown = cameras.get(state.camera).cloned().unwrap_or_else(|| s.track_no_camera.to_string());
                        egui::ComboBox::from_id_salt(format!("{row}/body/camera"))
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                for (i, name) in cameras.iter().enumerate() {
                                    ui.selectable_value(&mut state.camera, i, name.as_str());
                                }
                            })
                            .response
                    });
                    if let Some(error) = &camera_error {
                        note(ui, error);
                    }
                    if ui.small_button(s.track_refresh).clicked() {
                        actions.push(Action::Tracking(Request::ListCameras));
                    }
                }
                1 => {
                    field(ui, s.track_file, |ui| ui.text_edit_singleline(&mut state.video));
                }
                _ => {
                    field(ui, s.track_port, |ui| ui.text_edit_singleline(&mut state.vmc_port));
                    lan_switch(ui, state, s);
                }
            }
        });
        if state.body_kind == 2 {
            lan_addresses_line(ui, state, &state.vmc_port, s);
        }
        if is_running {
            if ui.button(s.track_stop).clicked() {
                actions.push(Action::Tracking(Request::StopBody { character: index }));
            }
        } else {
            let source = match state.body_kind {
                0 => cameras.get(state.camera).map(|name| BodySource::Camera { index: state.camera, name: name.clone() }),
                1 => (!state.video.trim().is_empty()).then(|| BodySource::VideoFile(state.video.trim().into())),
                _ => port(&state.vmc_port).map(|port| BodySource::Vmc { port, listen: state.vmc_listen() }),
            };
            if ui.add_enabled(source.is_some(), egui::Button::new(s.track_start)).clicked()
                && let Some(source) = source
            {
                actions.push(Action::Tracking(Request::StartBody { character: index, source }));
            }
        }
        status_lines(ui, current, s);
        vmc_lines(ui, current, s);
        // A picture exists for the webcam and the video file, not for VMC.
        if let Some(state) = shell.tracking.rows.get_mut(&index) {
            if is_running && current.is_some_and(|st| st.picture && st.error.is_none()) {
                body_preview(ui, state, index, s);
            } else {
                state.preview_texture = None;
            }
        }
        ui.separator();
        field(ui, s.track_weight, |ui| ui.add(egui::Slider::new(&mut weight, 0.0..=1.0).fixed_decimals(2)));
        field(ui, s.track_upper_body, |ui| switch(ui, &mut upper));
        field(ui, s.track_mirror, |ui| switch(ui, &mut mirror));
        field(ui, s.track_smooth, |ui| ui.add(egui::Slider::new(&mut smooth, 0.0..=1.0).fixed_decimals(2)));
        note(ui, s.track_body_note);
    });
    write_back(flow, &node, before, (weight, upper, mirror, smooth));
}

fn write_back(flow: &mut Value, node: &str, before: (f32, bool, bool, f32), after: (f32, bool, bool, f32)) {
    if after.0 != before.0 {
        animate::set_flow_param(flow, node, param::BODY_WEIGHT, Value::from(after.0 as f64));
    }
    if after.1 != before.1 {
        animate::set_flow_param(flow, node, param::UPPER_BODY, Value::from(after.1));
    }
    if after.2 != before.2 {
        animate::set_flow_param(flow, node, param::BODY_MIRROR, Value::from(after.2));
    }
    if after.3 != before.3 {
        animate::set_flow_param(flow, node, param::SMOOTH, Value::from(after.3 as f64));
    }
}

/// The face card of character row `index`.
#[allow(clippy::too_many_arguments)]
pub fn face_card(
    ui: &mut Ui,
    shell: &mut Shell,
    row: &str,
    index: usize,
    flow: &mut Value,
    status: Option<&Status>,
    s: &Strings,
    actions: &mut Vec<Action>,
) {
    let node = animate::node_id(animate::LIVE_SOURCE, index);
    let current = status.and_then(|st| st.face.get(&index));
    let mut weight = flow_f64(flow, &node, param::FACE_WEIGHT, 1.0) as f32;
    let mut mirror = flow_bool_or(flow, &node, param::FACE_MIRROR, false);
    let before = (weight, mirror);
    let value = summary(current, s);
    card(ui, shell, &format!("{row}/face"), "card.face", s.card_face, &value, None, false, |ui, shell| {
        let state = shell.tracking.rows.entry(index).or_default();
        let is_running = running(current);
        let mut ip_error = false;
        ui.add_enabled_ui(!is_running, |ui| {
            field(ui, s.track_source, |ui| {
                egui::ComboBox::from_id_salt(format!("{row}/face/source"))
                    .selected_text(state.face_kind().label(s))
                    .show_ui(ui, |ui| {
                        let mut response = None;
                        for (i, kind) in FACE_KINDS.iter().enumerate() {
                            let r = ui.selectable_value(&mut state.face_kind, i, kind.label(s));
                            response = Some(response.map_or(r.clone(), |old: egui::Response| old.union(r)));
                        }
                        response
                    })
                    .response
            });
            let kind = state.face_kind();
            if kind.needs_phone() {
                let label = if kind == FaceKind::IFacialMocap { s.track_phone_ip_auto } else { s.track_phone_ip };
                field(ui, label, |ui| ui.text_edit_singleline(&mut state.phone_ip));
                ip_error = !state.phone_ip.trim().is_empty() && phone_ip(&state.phone_ip).is_none();
                if ip_error {
                    note(ui, s.track_bad_ip);
                }
            }
            match kind {
                FaceKind::Vmc => {
                    field(ui, s.track_port, |ui| ui.text_edit_singleline(&mut state.face_vmc_port));
                    lan_switch(ui, state, s);
                }
                FaceKind::RhyLive => {
                    field(ui, s.track_port, |ui| ui.text_edit_singleline(&mut state.rhylive_port));
                }
                FaceKind::OpenSeeFace => {
                    field(ui, s.track_port, |ui| ui.text_edit_singleline(&mut state.openseeface_port));
                }
                FaceKind::Recording => {
                    field(ui, s.track_file, |ui| ui.text_edit_singleline(&mut state.recording));
                }
                FaceKind::IFacialMocap => {}
            }
        });
        ui.horizontal(|ui| {
            if is_running {
                if ui.button(s.track_disconnect).clicked() {
                    actions.push(Action::Tracking(Request::StopFace { character: index }));
                }
                if ui.button(s.track_calibrate).clicked() {
                    actions.push(Action::Tracking(Request::CalibrateFace { character: index }));
                }
            } else {
                let source = state.face_source();
                let label = if state.face_kind() == FaceKind::Recording { s.track_start } else { s.track_connect };
                if ui.add_enabled(source.is_some(), egui::Button::new(label)).clicked()
                    && let Some(source) = source
                {
                    actions.push(Action::Tracking(Request::StartFace { character: index, source }));
                }
            }
        });
        if let Some(state) = shell.tracking.rows.get(&index)
            && state.face_kind() == FaceKind::Vmc
        {
            lan_addresses_line(ui, state, &state.face_vmc_port, s);
        }
        if shell.tracking.rows.get(&index).is_some_and(|st| st.face_kind() == FaceKind::IFacialMocap) {
            pairing_panel(ui, &mut shell.tracking, current, s);
        }
        status_lines(ui, current, s);
        vmc_lines(ui, current, s);
        ui.separator();
        field(ui, s.track_weight, |ui| ui.add(egui::Slider::new(&mut weight, 0.0..=1.0).fixed_decimals(2)));
        field(ui, s.track_mirror, |ui| switch(ui, &mut mirror));
        let kind = shell.tracking.rows.get(&index).map(RowState::face_kind).unwrap_or(FACE_KINDS[0]);
        note(ui, kind.note(s));
    });
    if weight != before.0 {
        animate::set_flow_param(flow, &node, param::FACE_WEIGHT, Value::from(weight as f64));
    }
    if mirror != before.1 {
        animate::set_flow_param(flow, &node, param::FACE_MIRROR, Value::from(mirror));
    }
}

/// The iPhone pairing panel: the QR code (iFacialMocap's App Store page; the
/// app has no URL scheme that could carry this PC's address), this PC's
/// address in large type, and whether a phone has been found.
fn pairing_panel(ui: &mut Ui, cards: &mut CardState, current: Option<&SourceStatus>, s: &Strings) {
    let phone = current.and_then(|st| st.phone.as_deref()).and_then(|p| p.parse::<Ipv4Addr>().ok());
    let receiving = current.is_some_and(|st| st.running && !st.waiting);
    if let (Some(phone), true) = (phone, receiving) {
        ui.label(RichText::new(crate::i18n::fill(s.track_pair_connected, &phone.to_string())).size(13.0).strong());
        return;
    }
    let networks = cards.networks();
    let texture = cards.qr_texture(ui.ctx());
    ui.add_space(4.0);
    ui.label(RichText::new(s.track_pair_scan).size(12.5).strong());
    let side = ui.available_width().min(180.0);
    ui.vertical_centered(|ui| {
        ui.add(egui::Image::new(&texture).fit_to_exact_size(egui::vec2(side, side)));
    });
    ui.label(RichText::new(s.track_pair_open).size(12.0));
    match crate::tracking::address_for_phone(&networks, phone) {
        Some(pc) => {
            note(ui, s.track_pair_manual);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(pc.to_string()).size(24.0).strong().monospace());
            });
            let others: Vec<String> = networks.iter().map(|(ip, _)| ip.to_string()).filter(|ip| *ip != pc.to_string()).collect();
            if !others.is_empty() {
                note(ui, &crate::i18n::fill(s.track_pair_other, &others.join("  ")));
            }
        }
        None => note(ui, s.track_lan_unknown),
    }
    note(ui, s.track_pair_firewall);
}

/// A phone address typed in the card (a usable unicast IPv4 address).
pub fn phone_ip(text: &str) -> Option<Ipv4Addr> {
    let ip: Ipv4Addr = text.trim().parse().ok()?;
    (!ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast() && !ip.is_loopback()).then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_addresses() {
        assert_eq!(phone_ip(" 192.168.1.23 "), Some(Ipv4Addr::new(192, 168, 1, 23)));
        for bad in ["", "0.0.0.0", "255.255.255.255", "224.0.0.1", "127.0.0.1", "192.168.1", "phone"] {
            assert_eq!(phone_ip(bad), None, "{bad}");
        }
    }

    #[test]
    fn default_paths_point_at_the_cc0_samples() {
        let row = RowState::default();
        assert!(row.video.ends_with("bim-pahang/BIM_Pahang.webm"));
        assert!(row.recording.ends_with("generated/synthetic-face-30s.txt"));
        assert_eq!(row.vmc_port, "39539");
    }

    #[test]
    fn face_sources_default_to_vmc() {
        let mut row = RowState::default();
        assert_eq!(row.face_kind(), FaceKind::Vmc);
        assert_eq!(row.face_source(), Some(FaceSource::Vmc { port: 39539, listen: Listen::Loopback }));
        row.vmc_lan = true;
        assert_eq!(row.face_source(), Some(FaceSource::Vmc { port: 39539, listen: Listen::LocalNetwork }));
        row.vmc_lan = false;
        row.face_vmc_port = "0".into();
        assert_eq!(row.face_source(), None);

        row.face_kind = 1;
        assert_eq!(row.face_source(), Some(FaceSource::Phone(None)), "no IP: find the phone by itself");
        row.phone_ip = "192.168".into();
        assert_eq!(row.face_source(), None, "a half-typed IP does not connect");
        row.phone_ip = "192.168.1.23".into();
        assert_eq!(row.face_source(), Some(FaceSource::Phone(Some(Ipv4Addr::new(192, 168, 1, 23)))));
        let mut cards = CardState::default();
        cards.rows.insert(0, row.clone());
        cards.select_iphone_auto(0);
        assert_eq!(cards.rows[&0].face_source(), Some(FaceSource::Phone(None)));

        row.face_kind = 2;
        assert_eq!(
            row.face_source(),
            Some(FaceSource::RhyLive { phone: Ipv4Addr::new(192, 168, 1, 23), port: RHYLIVE_PORT })
        );
        row.face_kind = 3;
        assert_eq!(row.face_source(), Some(FaceSource::OpenSeeFace { port: 11573 }));
        row.face_kind = 4;
        assert!(matches!(row.face_source(), Some(FaceSource::Recording(_))));
        row.face_kind = 99;
        assert_eq!(row.face_kind(), FaceKind::Recording);
    }
}
