//! Interactive contents of a single native bubble. Paging is local; only
//! selecting a displayed entry asks the window to perform an action.
use super::{UiInfo, glass};
use crate::auto_ui::Bubble;
use crate::control::SuggestionRequest;
use crate::i18n::Lang;
use crate::tracking_ui::CardState;
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

/// The settings bubble that opens beside the preview.
const SIDE_WIDTH: f32 = 260.0;

#[derive(Default)]
struct Capture {
    closed: bool,
    due: f64,
    texture: Option<egui::TextureHandle>,
    status: &'static str,
    row: Option<usize>,
    expanded: bool,
    selected: Option<usize>,
    last_focus: Option<(usize,bool)>,
    more: bool,
    curve_open: bool,
}

impl Capture {
    fn draw(&mut self, ui: &mut Ui, rect: Rect, info: &UiInfo, kind: crate::capture_preview::Kind) {
        use crate::capture_preview::{self, Kind, Sample};
        if info.suggestions.window_hidden {
            self.texture = None;
            self.due = 0.0;
            return;
        }
        let now = ui.input(|i| i.time);
        let row = info.suggestions.menu.capture_row;
        use connect_motion::ArkitBlendShape as A;
        let tuning = kind==Kind::Phone && self.expanded;
        let selected=*self.selected.get_or_insert(A::MouthClose as usize);
        let side=rect.width().min((rect.height()-14.0).max(1.0));
        let area=Rect::from_center_size(egui::pos2(rect.center().x,rect.top()+side*0.5),Vec2::splat(side));
        let mirror = tuning && kind.preview_mirror(row);
        let focus=tuning.then_some((selected,mirror));
        let dirty=focus!=self.last_focus;
        if now >= self.due || self.row != row || dirty {
            self.last_focus=focus;
            self.row = row;
            let sample = capture_preview::sample_focus(kind, row,focus.map(|p|p.0));
            let last = self.status;
            self.status = sample.status();
            let rest;
            let image = match &sample {
                Sample::Live(im) => Some(im),
                _ if kind == Kind::Phone && (dirty || self.texture.is_none() || last != self.status) => {
                    if tuning {rest=capture_preview::rendered_face(&connect_motion::MotionFrame::new(0.0),mirror,Some(selected));Some(&rest)}
                    else {Some(capture_preview::neutral())}
                },
                _ => None,
            };
            if let Some(im) = image {
                let dimensions=[im.width() as usize,im.height() as usize];
                let color=if let Some(face)=im.as_rgba8(){
                    egui::ColorImage::from_rgba_unmultiplied(dimensions,face.as_raw())
                }else{egui::ColorImage::from_rgb(dimensions,im.as_bytes())};
                let options = egui::TextureOptions::LINEAR;
                if let Some(texture) = &mut self.texture { texture.set(color,options); }
                else { self.texture = Some(ui.ctx().load_texture("capture-content",color,options)); }
            } else if kind == Kind::Body { self.texture = None; }
            self.due = now + 0.1;
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        let zh = info.lang == Lang::ZhTw;
        let status = match (self.status,zh) {
            ("live",true) => "接收中", ("live",false) => "Live",
            ("lost",true) => "訊號中斷", ("lost",false) => "Signal lost",
            ("no_pose",true) => "未偵測到人體", ("no_pose",false) => "No pose detected",
            (_,true) => "等待訊號", (_,false) => "Waiting for signal",
        };
        if let Some(texture) = &self.texture {

            ui.painter().image(texture.id(),area,Rect::from_min_max(Pos2::ZERO,egui::pos2(1.0,1.0)),Color32::WHITE);
        }
        if tuning {
            let name=A::ALL.get(selected).map(|s|s.name()).unwrap_or(if selected==A::ALL.len(){"headRotation"}else{"eyeMovement"});
            for (i,(en,tw,key,channel,y)) in [
                ("Head","頭部","head",A::ALL.len(),0.12),("Brows","眉毛","brow",A::BrowInnerUp as usize,0.31),
                ("Cheeks","臉頰","cheek",A::CheekPuff as usize,0.57),("Jaw","下顎","jaw",A::JawOpen as usize,0.86),
                ("Eyes","眼睛","eye",A::ALL.len()+1,0.36),("Mouth","嘴巴","mouth",A::MouthClose as usize,0.70),
                ("Tongue","舌頭","tongue",A::TongueOut as usize,0.89)].into_iter().enumerate(){
                let x=if i<4 {rect.left()+17.0}else{rect.right()-17.0};
                let pill=Rect::from_center_size(egui::pos2(x,area.top()+side*y),egui::vec2(34.0,(side*0.13).clamp(9.0,17.0)));
                let active=name.starts_with(key)||(i==2 && name.starts_with("nose"));
                ui.painter().rect_filled(pill,9.0,if active{Color32::WHITE}else{Color32::from_gray(44)});
                ui.painter().text(pill.center(),egui::Align2::CENTER_CENTER,if zh{tw}else{en},egui::FontId::proportional(10.0),if active{Color32::BLACK}else{Color32::WHITE});
                if ui.interact(pill,ui.scope_id().with(("face region",i)),Sense::click()).clicked(){self.selected=Some(channel);}
            }
        }
        ui.painter().text(rect.center_bottom(),egui::Align2::CENTER_BOTTOM,status,egui::FontId::proportional(10.5),glass::TEXT);
    }
    fn settings(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        info: &UiInfo,
        kind: crate::capture_preview::Kind,
    ) {
        use crate::capture_preview::Kind;
        use connect_motion::{ArkitBlendShape as A, ExpressionKey};
        let Some(row) = info.suggestions.menu.capture_row else {
            return;
        };
        let zh = info.lang == Lang::ZhTw;
        let slot = crate::tracking::slot(row);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(rect.intersect(child.clip_rect()));
        egui::ScrollArea::vertical()
            .id_salt("capture-options")
            .max_height(rect.height())
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_max_width(rect.width() - 8.0);
                let mut settings = slot.preview_settings[kind as usize]
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                // The phone's mirror sits beside Done (below); the body's on top.
                if kind==Kind::Body {
                    let mut mirror=kind.displayed_mirror(&slot,settings.mirror);
                    if ui.checkbox(&mut mirror,if zh{"左右鏡像"}else{"Mirror"}).changed(){
                        settings.mirror=kind.displayed_mirror(&slot,mirror);
                    }
                }
                if kind == Kind::Phone {
                    let selected = self.selected.get_or_insert(A::MouthClose as usize);
                    let region = |s: A| {
                        let name=s.name();
                        if name.starts_with("eye") {0} else if name.starts_with("brow"){1}
                        else if name.starts_with("jaw"){2} else if name.starts_with("mouth"){3}
                        else if name.starts_with("tongue"){5} else {4}
                    };
                    let group=A::ALL.get(*selected).map(|s|region(*s)).unwrap_or(if *selected==A::ALL.len()+1{0}else{6});
                    ui.horizontal(|ui|{
                        let mut mirror=kind.displayed_mirror(&slot,settings.mirror);
                        if ui.checkbox(&mut mirror,if zh{"鏡像"}else{"Mirror"}).changed(){
                            settings.mirror=kind.displayed_mirror(&slot,mirror);
                        }
                        egui::ScrollArea::horizontal().id_salt("capture-channels").show(ui,|ui|{
                            ui.horizontal(|ui|{
                                if group==6{ui.label(if zh {"頭部旋轉"}else{"Head Rotation"});}
                                if group==0{ui.selectable_value(selected,A::ALL.len()+1,if zh{"眼球轉動"}else{"Eye Movement"});}
                                for &s in A::ALL.iter().filter(|s|region(**s)==group){
                                    ui.selectable_value(selected,s as usize,s.name());
                                }
                            });
                        });
                    });
                    if ui.small_button("•••").on_hover_text(if zh{"更多設定"}else{"More settings"}).clicked(){self.more=!self.more;}
                    'channel: {
                    if *selected>=A::ALL.len() {
                        let c=&mut settings.motion[*selected-A::ALL.len()];
                        let mut changed=ui.add(egui::Slider::new(&mut c.gain,0.0..=2.0).text(if zh{"倍率"}else{"Multiplier"})).changed();
                        changed|=ui.add(egui::Slider::new(&mut c.smoothing,0.0..=1.0).text(if zh{"平滑"}else{"Smoothing"})).changed();
                        if self.more && ui.small_button(if zh{"還原預設"}else{"Reset defaults"}).clicked(){*settings=Default::default();}
                        if changed{settings.reset_history();}
                        break 'channel;
                    }
                    let frame=crate::capture_preview::display_face(&slot);
                    let input_of=|s:A|frame.as_ref().and_then(|f|f.expressions.get(&ExpressionKey::Arkit(s))).unwrap_or(0.0);
                    let shape=A::ALL[*selected];
                    let input=input_of(shape);
                    if self.more {ui.small(match (crate::capture_preview::original_rig(), zh) {
                        (true, true) => "VMCFacial 原始臉模",
                        (true, false) => "VMCFacial face model",
                        (false, true) => "通用測試臉模",
                        (false, false) => "Generic test face",
                    });}
                    use crate::capture_preview::tuning::{LINE,response};
                    let c=&mut settings.channels[shape as usize];
                    ui.horizontal(|ui|{
                        ui.label(format!("{:.2} → {:.2}",input,c.output(input)));
                        if ui.small_button(if zh{"曲線"}else{"Curve"}).clicked(){self.curve_open=!self.curve_open;}
                    });
                    let mut changed=ui.add(egui::Slider::new(&mut c.gain,0.0..=3.0).step_by(0.05).suffix("×")
                        .text(if zh {"倍率"} else {"Gain"})).changed();
                    changed |= ui.add(egui::Slider::new(&mut c.smoothing,0.0..=1.0).step_by(0.05)
                        .text(if zh {"平滑"} else {"Smoothing"})).changed();
                    let mut enabled=c.curve.is_some();
                    if self.curve_open && ui.checkbox(&mut enabled, if zh {"反應曲線"}else{"Response curve"}).changed() {
                        c.curve=enabled.then_some(LINE);
                        changed=true;
                    }
                    if self.curve_open && let Some(points)=&mut c.curve {
                        let (rect,r)=ui.allocate_exact_size(egui::vec2(ui.available_width(),64.0),Sense::click_and_drag());
                        let plot=rect.shrink(5.0);
                        if (r.clicked()||r.dragged()) && let Some(p)=r.interact_pointer_pos() {
                            let i=((p.x-plot.left())/plot.width()*4.0).round().clamp(0.0,4.0) as usize;
                            points[i]=((plot.bottom()-p.y)/plot.height()).clamp(0.0,1.0);
                            changed=true;
                        }
                        let pos=|x:f32,y:f32|egui::pos2(plot.left()+x*plot.width(),plot.bottom()-y*plot.height());
                        let path=(0..=40).map(|i|{let x=i as f32/40.0;pos(x,response(points,x))}).collect();
                        ui.painter().line_segment([pos(0.0,0.0),pos(1.0,1.0)],Stroke::new(1.0,glass::WEAK));
                        ui.painter().add(egui::Shape::line(path,Stroke::new(1.5,glass::TEXT)));
                        for (i,y) in points.iter().enumerate(){ ui.painter().circle_filled(pos(i as f32/4.0,*y),3.0,glass::TEXT); }
                        let x=(input*c.gain).clamp(0.0,1.0);
                        ui.painter().circle_stroke(pos(x,response(points,x)),4.0,Stroke::new(1.5,egui::Color32::LIGHT_BLUE));
                    }
                    if self.more && ui.small_button(if zh {"還原此通道"}else{"Reset channel"}).clicked(){ *c=Default::default();changed=true;}
                    if changed {settings.reset_history();}
                    }
                    ui.add_space(4.0);
                    head_split(ui,&mut settings.head_split,zh);
                }
                if (self.more || kind==Kind::Body) && ui
                    .small_button(if zh { "還原預設" } else { "Reset defaults" })
                    .clicked()
                {
                    *settings = Default::default();
                }
            });
    }
    /// The row under the grey face: take the head as it is now as straight ahead.
    fn recorder(&mut self, ui: &mut Ui, rect: Rect, info: &UiInfo) {
        let Some(row) = info.suggestions.menu.capture_row else {
            return;
        };
        let slot = crate::tracking::slot(row);
        let zh = info.lang == Lang::ZhTw;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.horizontal(|ui| {
            if ui
                .add_enabled(slot.preview_face().is_some(), egui::Button::new(if zh { "校正" } else { "Calibrate" }).small())
                .on_hover_text(if zh { "把現在的頭當正面" } else { "Take the head as it is now as straight ahead" })
                .clicked()
            {
                slot.calibrate_face();
            }
        });
    }

    /// The preview's settings in their own bubble beside `anchor` (the
    /// preview bubble), closed with the cross in its corner.
    /// `stage` is the part of the window the bubbles live in.
    fn side(&mut self, ctx: &egui::Context, anchor: Rect, stage: Rect, info: &UiInfo, kind: crate::capture_preview::Kind) {
        let zh = info.lang == Lang::ZhTw;
        let screen = stage.intersect(ctx.content_rect()).shrink(6.0);
        let width = SIDE_WIDTH.min(screen.width());
        let x = if anchor.right() + 8.0 + width <= screen.right() {
            anchor.right() + 8.0
        } else {
            (anchor.left() - 8.0 - width).max(screen.left())
        };
        let height = (screen.height() * 0.8).clamp(160.0, 560.0).min(screen.height());
        let top = anchor.top().min(screen.bottom() - height).max(screen.top());
        let rect = Rect::from_min_size(egui::pos2(x, top), Vec2::new(width, height));
        egui::Area::new(egui::Id::unique(("capture-settings", kind as usize)))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                ui.set_min_size(rect.size());
                ui.set_max_size(rect.size());
                ui.set_clip_rect(rect);
                ui.painter().rect_filled(rect, CornerRadius::same(18), glass::FILL);
                ui.painter().rect_stroke(rect, CornerRadius::same(18), Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
                let inner = rect.shrink2(Vec2::new(10.0, 8.0));
                ui.style_mut().visuals.override_text_color = Some(glass::TEXT);
                ui.style_mut().visuals.widgets.inactive.weak_bg_fill = glass::FILL_HOVER;
                let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), 22.0));
                ui.painter().text(header.left_center(), egui::Align2::LEFT_CENTER,
                    if zh { "預覽參數" } else { "Preview settings" }, egui::FontId::proportional(13.0), glass::TEXT);
                let close = Rect::from_center_size(egui::pos2(header.right() - 11.0, header.center().y), Vec2::splat(22.0));
                let label = if zh { "關閉" } else { "Close" };
                let button = ui.put(close, egui::Button::new("×").frame(false)).on_hover_text(label);
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                if button.clicked() {
                    self.expanded = false;
                }
                let body = Rect::from_min_max(egui::pos2(inner.left(), header.bottom() + 6.0), inner.max);
                ui.set_clip_rect(rect.intersect(body.expand2(Vec2::new(6.0, 0.0))));
                self.settings(ui, body, info, kind);
            });
    }
}

/// How far the head turn reaches down the back, in its own folding section:
/// one folding group per bone with its three axes.
fn head_split(ui: &mut Ui, split: &mut crate::tracking::head_split::HeadSplit, zh: bool) {
    use crate::tracking::head_split::{COUNTER, NORMAL};
    egui::CollapsingHeader::new(if zh { "頭轉分到身體" } else { "Share head turn with body" })
        .id_salt("head-split")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut split.enabled, if zh { "開啟" } else { "On" })
                .on_hover_text(if zh { "頭轉時脖子、胸、脊椎也跟著轉一部分" } else { "The neck, chest and spine take part of the turn" });
            ui.add_enabled_ui(split.enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut split.counter, false, if zh { "一般" } else { "Normal" })
                        .on_hover_text(if zh { "身體跟著頭同方向轉" } else { "The body turns with the head" });
                    ui.selectable_value(&mut split.counter, true, if zh { "反向" } else { "Counter" })
                        .on_hover_text(if zh { "胸和脊椎有一部分反著轉" } else { "The chest and spine partly turn against the head" });
                });
                let bones = [("頭", "Head"), ("脖子", "Neck"), ("胸", "Chest"), ("脊椎", "Spine")];
                let axes = [("點頭", "Pitch"), ("轉頭", "Yaw"), ("歪頭", "Roll")];
                let factors = split.factors_mut();
                for (i, (tw, en)) in bones.into_iter().enumerate() {
                    let sum = factors[i].iter().map(|f| format!("{f:.2}")).collect::<Vec<_>>().join(" / ");
                    egui::CollapsingHeader::new(format!("{}  ·  {sum}", if zh { tw } else { en }))
                        .id_salt(("head-split-bone", i))
                        .show(ui, |ui| {
                            for (a, (tw, en)) in axes.into_iter().enumerate() {
                                ui.add(egui::Slider::new(&mut factors[i][a], -2.0..=2.0).step_by(0.05).text(if zh { tw } else { en }));
                            }
                        });
                }
                if ui.small_button(if zh { "還原這一組" } else { "Reset this profile" }).clicked() {
                    *split.factors_mut() = if split.counter { COUNTER } else { NORMAL };
                }
            });
        });
}

#[derive(Default)]
pub(super) struct State {
    picker: usize,
    /// The page of the character / scene grid; `None` until it is first
    /// drawn, then it opens on the page of the one on stage.
    page: Option<usize>,
    /// The grid's "add from file" tile was clicked; taken by the stage.
    import: bool,
    capture: Capture,
    thumbnail: Thumbnail,
    draft: String,
    prompt_editor: Option<String>,
    copied: bool,
    handed_off: bool,
}

impl State {
    pub(super) fn change_round(&mut self) {
        self.picker = 0;
        self.page = None;
        self.import = false;
        self.capture = Capture::default();
        self.prompt_editor = None;
        self.copied = false;
        self.handed_off = false;
    }

    pub(super) fn release_capture(&mut self) {
        self.capture.texture = None;
        self.capture.due = 0.0;
    }

    pub(super) fn select_prompt(&mut self, bubble: &Bubble, text: &str, round: &[Bubble]) {
        self.draft = text.to_owned();
        self.prompt_editor = (!round.iter().any(|b| b.kind == "chat")).then(|| bubble.id.clone());
        self.copied = false;
        self.handed_off = false;
    }

    pub(super) fn confirm_handoff(&mut self) {
        self.handed_off = true;
    }

    /// Whether the grid's "add from file" tile was clicked since last asked.
    pub(super) fn take_import(&mut self) -> bool {
        std::mem::take(&mut self.import)
    }

    fn is_editor(&self, bubble: &Bubble) -> bool {
        bubble.kind == "chat" || self.prompt_editor.as_ref() == Some(&bubble.id)
    }

    pub(super) fn size(&self, bubble: &Bubble, width: f32, view_height: f32) -> Option<Vec2> {
        if is_grid(bubble) && !self.is_editor(bubble) {
            let room = (view_height - 86.0).max(84.0);
            return Some(Vec2::new(width, Grid::new(width, room, grid_count(bubble)).height));
        }
        if bubble.kind=="qr" && !self.capture.closed {
            let face=(width-12.0).clamp(72.0,188.0);
            // Reserve space for the stage handle and actions equally in both modes.
            let base=(view_height-167.0).clamp(82.0,face+82.0);
            return Some(Vec2::new(width,base));
        }
        let height = if self.is_editor(bubble) {
            84.0
        } else {
            match bubble.kind {
                "picker" if bubble.id == "body:choose" => if self.capture.closed { 72.0 } else { (view_height - 200.0).clamp(80.0, 172.0) },
                "picker" => if view_height < 360.0 { 74.0 } else { 102.0 },
                "qr" => (view_height - 167.0).clamp(82.0, 186.0),
                _ => return None,
            }
        };
        Some(Vec2::new(width, height.min((view_height-86.0).max(84.0))))
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, bubble: &Bubble, size: Vec2, info: &UiInfo, tracking: &mut CardState) -> Option<SuggestionRequest> {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(18), glass::FILL);
        painter.rect_stroke(rect, CornerRadius::same(18), Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
        let inner = rect.shrink(6.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.style_mut().visuals.override_text_color = Some(glass::TEXT);
        child.style_mut().visuals.widgets.inactive.weak_bg_fill = glass::FILL_HOVER;
        if self.is_editor(bubble) {
            return self.editor(&mut child, inner, info);
        }
        let mut inner = inner;
        let phone = bubble.kind == "qr";
        if phone || bubble.id == "body:choose" {
            let zh = info.lang == Lang::ZhTw;
            let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), 18.0));
            let (chinese, english) = match (phone, self.capture.closed) {
                (true, false) => ("配對 QR 碼", "Pairing QR"),
                (true, true) => ("顯示灰臉", "Show face"),
                (false, false) => ("關閉預覽", "Hide preview"),
                (false, true) => ("顯示骨架", "Show pose"),
            };
            let toggle = if zh { chinese } else { english };
            let button = Rect::from_min_max(egui::pos2(header.right()-72.0,header.top()),header.max);
            if child.put(button, egui::Button::new(egui::RichText::new(toggle).size(11.0))).clicked() {
                self.capture.closed = !self.capture.closed;
                self.release_capture();
            }
            child.painter().text(header.left_center(),egui::Align2::LEFT_CENTER,if phone {"Data Preview : ARKit"} else {"Data Preview : Webcam"},egui::FontId::proportional(11.0),glass::WEAK);
            inner.min.y += 20.0;
            if !self.capture.closed {
                let mut picture = inner;
                let kind=if phone {crate::capture_preview::Kind::Phone}else{crate::capture_preview::Kind::Body};
                let bottom=if phone {36.0}else{42.0};
                picture.max.y=(inner.bottom()-bottom).max(inner.top()+12.0);
                self.capture.draw(&mut child,picture,info,kind);
                let icon=Rect::from_min_size(picture.right_bottom()-egui::vec2(22.0,20.0),egui::vec2(22.0,20.0));
                let btn=child.allocate_rect(icon,Sense::click()).on_hover_text(if zh {"預覽參數"}else{"Preview settings"});
                let c=icon.center();
                for dy in [-3.0,0.0,3.0] {
                    child.painter().line_segment([c+egui::vec2(-6.0,dy),c+egui::vec2(0.0,dy+3.0)],Stroke::new(1.4,glass::TEXT));
                    child.painter().line_segment([c+egui::vec2(0.0,dy+3.0),c+egui::vec2(6.0,dy)],Stroke::new(1.4,glass::TEXT));
                }
                if btn.clicked() { self.capture.expanded=!self.capture.expanded; }
                if self.capture.expanded {
                    let stage=ui.clip_rect();
                    self.capture.side(ui.ctx(),rect,stage,info,kind);
                }
                inner.min.y=picture.bottom();
                if phone {self.capture.recorder(&mut child,inner,info);return None;}
            }
        }
        match bubble.kind {
            "qr" => {
                let texture = tracking.qr_texture(ui.ctx());
                let label = "iFacialMocap · App Store";
                let waiting = bubble.id == "phone:qr" && info.suggestions.menu.current()
                    .is_some_and(|r| r.bubbles.iter().any(|b| b.id == "phone:stop"));
                let pc = waiting.then(|| crate::tracking::address_for_phone(&tracking.networks(), None)).flatten();
                let caption = pc.map_or_else(|| label.to_owned(), |ip| format!("{label}  ·  {ip}"));
                let side = (inner.height() - 18.0).min(inner.width()).floor();
                let qr = Rect::from_center_size(Pos2::new(inner.center().x, inner.top() + side * 0.5), Vec2::splat(side));
                child.put(qr, egui::Image::new(&texture).fit_to_exact_size(qr.size()).alt_text(label));
                let caption = if inner.width() < 210.0 && pc.is_some() { pc.unwrap().to_string() } else { caption };
                child.painter().text(Pos2::new(inner.center().x, inner.bottom()), egui::Align2::CENTER_BOTTOM, caption, egui::FontId::proportional(11.0), glass::TEXT);
                None
            }
            "picker" if is_grid(bubble) => self.grid(&mut child, inner, bubble, info),
            "picker" => self.picker(&mut child, inner, bubble, info),
            _ => None,
        }
    }

    fn editor(&mut self, ui: &mut Ui, rect: Rect, info: &UiInfo) -> Option<SuggestionRequest> {
        let zh = info.lang == Lang::ZhTw;
        let input_rect = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - 32.0));
        let edit = ui.put(input_rect, egui::TextEdit::singleline(&mut self.draft)
            .hint_text(if zh { "想讓 AI 做什麼？" } else { "Ask your AI…" }).char_limit(1200));
        if edit.changed() { self.copied = false; self.handed_off = false; }
        let button_rect = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 27.0), rect.max);
        if self.handed_off {
            let split = rect.left() + rect.width() * 0.44;
            let copy = Rect::from_min_max(button_rect.min, egui::pos2(split - 2.0, button_rect.bottom()));
            let retry = Rect::from_min_max(egui::pos2(split + 2.0, button_rect.top()), button_rect.max);
            let label = match (zh, self.copied) {
                (true, false) => "複製", (true, true) => "已複製",
                (false, false) => "Copy", (false, true) => "Copied",
            };
            if ui.put(copy, egui::Button::new(label)).clicked() {
                ui.ctx().copy_text(self.draft.clone());
                self.copied = true;
            }
            if info.suggestions.chat_available {
                let label = if zh { "再次交給面板" } else { "Open again" };
                if ui.put(retry, egui::Button::new(label)).clicked() {
                    return Some(SuggestionRequest::Chat { text: self.draft.trim().to_owned() });
                }
            } else {
                let label = if zh { "請到面板確認" } else { "Check panel" };
                ui.put(retry, egui::Label::new(label).truncate()).on_hover_text(label);
            }
            return None;
        }
        let can_send = info.suggestions.chat_available;
        let label = match (zh, can_send, self.copied) {
            (true, true, _) => "交給聊天面板",
            (false, true, _) => "Open in chat panel",
            (true, false, true) => "已複製",
            (false, false, true) => "Copied",
            (true, false, false) => "複製到聊天",
            (false, false, false) => "Copy to chat",
        };
        let confirm = ui.put(button_rect, egui::Button::new(label));
        let text = self.draft.trim();
        if text.is_empty() || !(confirm.clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))) {
            return None;
        }
        if can_send {
            Some(SuggestionRequest::Chat { text: text.to_owned() })
        } else {
            ui.ctx().copy_text(text.to_owned());
            self.copied = true;
            None
        }
    }

    fn picker(&mut self, ui: &mut Ui, rect: Rect, bubble: &Bubble, info: &UiInfo) -> Option<SuggestionRequest> {
        let run = bubble.run.as_ref()?;
        let zh = info.lang == Lang::ZhTw;
        let camera = run.id == "track_body";
        if bubble.options.is_empty() {
            let fallback = match (zh, camera) {
                (true, true) => "目前找不到攝影機", (false, true) => "No cameras found",
                (true, false) => "沒有可選項目", (false, false) => "No choices available",
            };
            let text = if camera { info.tracking.and_then(|t| t.camera_error.as_deref()).unwrap_or(fallback) } else { fallback };
            ui.put(rect, egui::Label::new(text).truncate()).on_hover_text(text);
            return None;
        }
        let count = bubble.options.len();
        self.picker = self.picker.min(count - 1);
        let prev = Rect::from_center_size(egui::pos2(rect.left() + 14.0, rect.center().y), Vec2::new(27.0, 36.0));
        let next = Rect::from_center_size(egui::pos2(rect.right() - 14.0, rect.center().y), prev.size());
        if count > 1 {
            let prev_label = if zh { "上一個" } else { "Previous" };
            let next_label = if zh { "下一個" } else { "Next" };
            let left = ui.put(prev, egui::Button::new("‹")).on_hover_text(prev_label);
            let right = ui.put(next, egui::Button::new("›")).on_hover_text(next_label);
            left.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, prev_label));
            right.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, next_label));
            if left.clicked() { self.picker = (self.picker + count - 1) % count; }
            if right.clicked() { self.picker = (self.picker + 1) % count; }
        }
        let item = &bubble.options[self.picker];
        let middle = Rect::from_min_max(egui::pos2(prev.right() + 3.0, rect.top()), egui::pos2(next.left() - 3.0, rect.bottom()));
        let select = ui.interact(middle, ui.scope_id().with("select"), Sense::click());
        select.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.title));
        if select.hovered() || select.has_focus() {
            ui.painter().rect_stroke(middle, CornerRadius::same(8), Stroke::new(1.0, glass::TEXT), egui::StrokeKind::Inside);
        }
        let preview = Rect::from_min_max(middle.min, egui::pos2(middle.right(), middle.bottom() - 32.0));
        let image = if camera { None } else { self.thumbnail.get(ui.ctx(), run.id, &item.name, info) };
        if let Some(texture) = image {
            let factor = (preview.width() / texture.size_vec2().x).min(preview.height() / texture.size_vec2().y);
            ui.painter().image(texture.id(), Rect::from_center_size(preview.center(), texture.size_vec2() * factor),
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let role = if camera { "card.body" } else if run.id == "change_scene" { "card.scene" } else { "card.character" };
            if let Some(icons) = crate::icons::get(ui.ctx()) {
                let side = preview.height().min(26.0);
                icons.paint(ui, role, Rect::from_center_size(preview.center(), Vec2::splat(side)), glass::ICON, 0.0);
            }
        }
        let label_rect = Rect::from_min_max(egui::pos2(middle.left(), middle.bottom() - 32.0), egui::pos2(middle.right(), middle.bottom() - 13.0));
        let mut job = egui::text::LayoutJob::simple(item.title.clone(), egui::FontId::proportional(13.0), glass::TEXT, label_rect.width());
        job.wrap.max_rows = 1;
        let label = ui.fonts_mut(|f| f.layout_job(job));
        ui.painter().galley(label_rect.center() - label.size() * 0.5, label, glass::TEXT);
        ui.painter().text(middle.center_bottom(), egui::Align2::CENTER_BOTTOM, format!("{} / {count}", self.picker + 1), egui::FontId::proportional(11.0), glass::WEAK);
        let clicked = select.clicked();
        select.on_hover_text(&item.title);
        clicked.then(|| SuggestionRequest::Run { id: run.id.into(), revision: info.suggestions.revision, choice: Some(item.name.clone()), from_panel: false })
    }

    /// The character / scene card: a title with which one is on stage, a
    /// page of thumbnails (the one on stage ringed and ticked), an "add from
    /// file" tile after the characters, and arrows with page dots.
    fn grid(&mut self, ui: &mut Ui, inner: Rect, bubble: &Bubble, info: &UiInfo) -> Option<SuggestionRequest> {
        let run = bubble.run.as_ref()?;
        let zh = info.lang == Lang::ZhTw;
        let scene = run.id == "change_scene";
        let card = inner.expand(6.0);
        let count = grid_count(bubble);
        let g = Grid::new(card.width(), card.height() + 0.5, count);
        let per_page = g.per_page();
        let pages = count.div_ceil(per_page).max(1);
        let current = if scene { None } else { info.model_name };
        let chosen = current.and_then(|name| bubble.options.iter().position(|o| o.name == name));
        let page = self.page.get_or_insert(chosen.unwrap_or(0) / per_page);
        *page = (*page).min(pages - 1);
        let page = *page;
        let painter = ui.painter().clone();
        let left = card.left() + Grid::PAD;
        let right = card.right() - Grid::PAD;

        // Title and the "n / total" pill.
        let head_y = card.top() + Grid::PAD + Grid::HEAD / 2.0 - 3.0;
        let title = match (scene, zh) {
            (false, true) => "角色選取", (false, false) => "Characters",
            (true, true) => "場景選取", (true, false) => "Scenes",
        };
        painter.text(Pos2::new(left + 2.0, head_y), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(16.0), glass::TEXT);
        let total = bubble.options.len();
        let tally = match chosen { Some(i) => format!("{} / {total}", i + 1), None => total.to_string() };
        let tally = ui.fonts_mut(|f| f.layout_no_wrap(tally, egui::FontId::proportional(11.5), glass::WEAK));
        let pill = Rect::from_min_max(Pos2::new(right - tally.size().x - 28.0, head_y - 11.0), Pos2::new(right, head_y + 11.0));
        painter.rect_filled(pill, CornerRadius::same(11), glass::FILL_HOVER);
        painter.rect_stroke(pill, CornerRadius::same(11), Stroke::new(1.0, glass::EDGE), egui::StrokeKind::Inside);
        painter.circle_filled(Pos2::new(pill.left() + 11.0, head_y), 3.0, glass::TEXT);
        painter.galley(Pos2::new(pill.left() + 19.0, head_y - tally.size().y / 2.0), tally, glass::WEAK);

        // The tiles of this page.
        let top = card.top() + Grid::PAD + Grid::HEAD;
        let mut request = None;
        for slot in 0..per_page {
            let index = page * per_page + slot;
            if index >= count { break; }
            let (row, col) = (slot / g.cols, slot % g.cols);
            let x = left + col as f32 * (g.col + Grid::GAP) + (g.col - g.tile) / 2.0;
            let y = top + row as f32 * (g.tile + Grid::LABEL + Grid::GAP);
            let tile = Rect::from_min_size(Pos2::new(x, y), Vec2::splat(g.tile));
            let label_rect = Rect::from_min_size(Pos2::new(left + col as f32 * (g.col + Grid::GAP), tile.bottom()), Vec2::new(g.col, Grid::LABEL));
            let response = ui.interact(tile.union(label_rect), ui.scope_id().with(("grid", index)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let lit = response.hovered() || response.has_focus();
            let radius = CornerRadius::same(12);
            let name = if let Some(item) = bubble.options.get(index) {
                let on_stage = chosen == Some(index);
                painter.rect_filled(tile, radius, if lit { glass::FILL_HOVER } else { Color32::from_rgba_premultiplied(40, 40, 40, 190) });
                match self.thumbnail.get(ui.ctx(), run.id, &item.name, info) {
                    Some(texture) => {
                        // Fill the square: crop the longer side.
                        let s = texture.size_vec2();
                        let (u, v) = if s.x > s.y { ((1.0 - s.y / s.x) / 2.0, 0.0) } else { (0.0, (1.0 - s.x / s.y) / 2.0) };
                        let uv = Rect::from_min_max(Pos2::new(u, v), Pos2::new(1.0 - u, 1.0 - v));
                        egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                            .uv(uv).corner_radius(radius).paint_at(ui, tile.shrink(1.0));
                    }
                    None => {
                        let role = if scene { "card.scene" } else { "card.character" };
                        if let Some(icons) = crate::icons::get(ui.ctx()) {
                            icons.paint(ui, role, Rect::from_center_size(tile.center(), Vec2::splat((g.tile * 0.3).min(28.0))), glass::ICON, 0.0);
                        }
                    }
                }
                if on_stage {
                    painter.rect_stroke(tile, radius, Stroke::new(2.0, CHOSEN), egui::StrokeKind::Outside);
                    let c = Pos2::new(tile.right() - 11.0, tile.top() + 11.0);
                    painter.circle_filled(c, 8.0, Color32::from_rgba_premultiplied(18, 22, 30, 210));
                    painter.circle_stroke(c, 8.0, Stroke::new(1.3, Color32::WHITE));
                    let tick = Stroke::new(1.6, Color32::WHITE);
                    painter.line_segment([c + Vec2::new(-3.6, 0.2), c + Vec2::new(-1.0, 2.8)], tick);
                    painter.line_segment([c + Vec2::new(-1.0, 2.8), c + Vec2::new(3.8, -2.6)], tick);
                } else {
                    painter.rect_stroke(tile, radius, Stroke::new(1.0, if lit { glass::TEXT } else { glass::EDGE }), egui::StrokeKind::Inside);
                }
                if response.clicked() && !on_stage {
                    request = Some(SuggestionRequest::Run { id: run.id.into(), revision: info.suggestions.revision, choice: Some(item.name.clone()), from_panel: false });
                }
                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on_stage, &item.title));
                response.on_hover_text(&item.title);
                item.title.clone()
            } else {
                // Add from file: a dashed tile with a plus and a page.
                let add = if zh { "加入檔案" } else { "Add file" };
                painter.rect_filled(tile, radius, if lit { glass::FILL_HOVER } else { Color32::from_rgba_premultiplied(24, 24, 24, 120) });
                dashed_round_rect(&painter, tile.shrink(1.0), 11.0, Stroke::new(1.2, if lit { glass::TEXT } else { glass::WEAK }));
                let c = tile.center();
                let arm = (g.tile * 0.13).clamp(6.0, 11.0);
                let plus = Stroke::new(1.8, glass::TEXT);
                painter.line_segment([c - Vec2::new(arm, 0.0), c + Vec2::new(arm, 0.0)], plus);
                painter.line_segment([c - Vec2::new(0.0, arm), c + Vec2::new(0.0, arm)], plus);
                if g.tile >= 56.0 {
                    let page_rect = Rect::from_min_size(tile.right_bottom() - Vec2::new(22.0, 24.0), Vec2::new(10.0, 13.0));
                    let fold = 3.5;
                    let p = page_rect;
                    painter.add(egui::Shape::line(vec![
                        Pos2::new(p.right() - fold, p.top()), p.left_top(), p.left_bottom(), p.right_bottom(),
                        Pos2::new(p.right(), p.top() + fold), Pos2::new(p.right() - fold, p.top()),
                        Pos2::new(p.right() - fold, p.top() + fold), Pos2::new(p.right(), p.top() + fold),
                    ], Stroke::new(1.1, glass::WEAK)));
                }
                if response.clicked() { self.import = true; }
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, add));
                response.on_hover_text(if zh { "從電腦選一個 .vrm 檔加進來" } else { "Pick a .vrm file on this PC" });
                add.to_owned()
            };
            let mut job = egui::text::LayoutJob::simple(name, egui::FontId::proportional(12.0), glass::TEXT, label_rect.width());
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            painter.galley(Pos2::new(label_rect.center().x - galley.size().x / 2.0, label_rect.top() + 4.0), galley, glass::TEXT);
        }

        // Arrows and page dots.
        if g.footer {
            let y = card.bottom() - Grid::PAD - 12.0;
            let step = |ui: &mut Ui, x: f32, back: bool| {
                let rect = Rect::from_center_size(Pos2::new(x, y), Vec2::new(30.0, 26.0));
                let label = match (zh, back) { (true, true) => "上一頁", (true, false) => "下一頁", (false, true) => "Previous page", (false, false) => "Next page" };
                let response = ui.interact(rect, ui.scope_id().with(("page", back)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                let (face, fill) = glass::button_face(rect, &response);
                let painter = ui.painter();
                painter.rect_filled(face, CornerRadius::same(8), fill);
                painter.rect_stroke(face, CornerRadius::same(8), Stroke::new(1.0, if response.has_focus() { glass::TEXT } else { glass::EDGE }), egui::StrokeKind::Inside);
                chevron(painter, face.center(), back, Stroke::new(1.6, glass::TEXT));
                response.on_hover_text(label).clicked()
            };
            let mut next = page;
            if step(ui, left + 15.0, true) { next = (page + pages - 1) % pages; }
            if step(ui, right - 15.0, false) { next = (page + 1) % pages; }
            self.page = Some(next);
            let dots = pages.min(5);
            let lit = if pages <= dots { page } else { (page * (dots - 1) + (pages - 1) / 2) / (pages - 1) };
            let text = ui.fonts_mut(|f| f.layout_no_wrap(format!("{} / {pages}", page + 1), egui::FontId::proportional(11.5), glass::WEAK));
            let (before, after) = (dots.div_ceil(2), dots / 2);
            let spacing = 10.0;
            let width = (before + after) as f32 * spacing + text.size().x + 12.0;
            let mut x = card.center().x - width / 2.0 + spacing / 2.0;
            for dot in 0..dots {
                if dot == before {
                    painter.galley(Pos2::new(x - spacing / 2.0 + 6.0, y - text.size().y / 2.0), text.clone(), glass::WEAK);
                    x += text.size().x + 12.0;
                }
                let on = dot == lit;
                painter.circle_filled(Pos2::new(x, y), if on { 3.2 } else { 2.4 }, if on { glass::TEXT } else { glass::WEAK.gamma_multiply(0.55) });
                x += spacing;
            }
            if after == 0 {
                painter.galley(Pos2::new(x - spacing / 2.0 + 6.0, y - text.size().y / 2.0), text, glass::WEAK);
            }
        }
        request
    }
}

/// Decode at most one catalog image at a time, away from the render thread,
/// and keep every finished one (a missing preview too, so it is not decoded
/// over and over): the grid shows a page of them at once.
#[derive(Default)]
struct Thumbnail {
    loading: Option<(PathBuf, String, Receiver<Option<egui::ColorImage>>)>,
    ready: std::collections::HashMap<(PathBuf, String), Option<egui::TextureHandle>>,
}

impl Thumbnail {
    fn get(&mut self, ctx: &egui::Context, kind: &str, name: &str, info: &UiInfo) -> Option<egui::TextureHandle> {
        let workspace_root;
        let (root, name) = if kind == "change_scene" {
            (info.scenes_root?, name)
        } else if let Some(file) = name.strip_prefix(crate::catalog::WORKSPACE_PREFIX) {
            workspace_root = crate::catalog::workspace_characters(Path::new(info.workspace?));
            (workspace_root.as_path(), file)
        } else {
            (info.models_root?, name)
        };
        if let Some((dir, old, receiver)) = &self.loading {
            let done = match receiver.try_recv() {
                Ok(image) => Some(image.map(|im| ctx.load_texture("bubble-preview", im, egui::TextureOptions::LINEAR))),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(texture) = done {
                self.ready.insert((dir.clone(), old.clone()), texture);
                self.loading = None;
            }
        }
        if let Some(texture) = self.ready.get(&(root.to_owned(), name.to_owned())) {
            return texture.clone();
        }
        if self.loading.is_none() {
            let (dir, file) = (root.to_owned(), name.to_owned());
            let (send, receive) = std::sync::mpsc::sync_channel(1);
            let wake = ctx.clone();
            self.loading = Some((dir.clone(), file.clone(), receive));
            std::thread::spawn(move || {
                let image = crate::bubble_preview::image(&dir, &file).map(|im|
                    egui::ColorImage::from_rgba_unmultiplied([im.width() as usize, im.height() as usize], im.as_raw()));
                let _ = send.send(image);
                wake.request_repaint();
            });
        }
        None
    }
}

/// The run ids whose grid ends with an "add from file" tile.
fn can_import(bubble: &Bubble) -> bool {
    bubble.run.as_ref().is_some_and(|run| matches!(run.id, "add_character" | "change_character"))
}

/// A character or scene picker: shown as a card of thumbnails. The camera
/// picker keeps its one-at-a-time row (it has a live preview above it).
fn is_grid(bubble: &Bubble) -> bool {
    bubble.kind == "picker"
        && bubble.run.as_ref().is_some_and(|run| run.id != "track_body")
        && (!bubble.options.is_empty() || can_import(bubble))
}

/// Tiles in the grid: the options, and the "add from file" tile.
fn grid_count(bubble: &Bubble) -> usize {
    bubble.options.len() + usize::from(can_import(bubble))
}

/// Where the grid card puts things: a title row, up to two rows of square
/// tiles with a name under each, and (when there is more than one page)
/// a row of arrows and page dots.
struct Grid {
    cols: usize,
    rows: usize,
    col: f32,
    tile: f32,
    footer: bool,
    height: f32,
}

impl Grid {
    const PAD: f32 = 12.0;
    const GAP: f32 = 8.0;
    const HEAD: f32 = 34.0;
    const LABEL: f32 = 20.0;
    const FOOT: f32 = 34.0;

    fn new(width: f32, room: f32, count: usize) -> Self {
        let inner = width - 2.0 * Self::PAD;
        let cols = if inner >= 200.0 { 3 } else { 2 };
        let col = ((inner - Self::GAP * (cols - 1) as f32) / cols as f32).floor();
        let mut tile = col.min(104.0);
        let fixed = 2.0 * Self::PAD + Self::HEAD;
        let fit = |footer: bool| {
            let free = room - fixed - if footer { Self::FOOT } else { 0.0 } + Self::GAP;
            ((free / (tile + Self::LABEL + Self::GAP)).floor() as usize).max(1)
        };
        let mut rows = count.div_ceil(cols).clamp(1, 2).min(fit(false));
        let footer = cols * rows < count;
        if footer { rows = rows.min(fit(true)); }
        let free = room - fixed - if footer { Self::FOOT } else { 0.0 };
        if rows == 1 && tile + Self::LABEL > free { tile = (free - Self::LABEL).max(28.0); }
        let height = fixed + rows as f32 * (tile + Self::LABEL) + (rows - 1) as f32 * Self::GAP
            + if footer { Self::FOOT } else { 0.0 };
        Grid { cols, rows, col, tile, footer, height }
    }

    fn per_page(&self) -> usize { self.cols * self.rows }
}

/// The ring and the tick on the tile of the one on stage.
const CHOSEN: Color32 = Color32::from_rgb(168, 204, 255);

fn chevron(painter: &egui::Painter, c: Pos2, left: bool, stroke: Stroke) {
    let d = if left { 1.0 } else { -1.0 };
    painter.line_segment([c + Vec2::new(2.5 * d, -5.0), c + Vec2::new(-2.5 * d, 0.0)], stroke);
    painter.line_segment([c + Vec2::new(-2.5 * d, 0.0), c + Vec2::new(2.5 * d, 5.0)], stroke);
}

fn dashed_round_rect(painter: &egui::Painter, rect: Rect, r: f32, stroke: Stroke) {
    let (a, b) = (rect.min, rect.max);
    for side in [
        [Pos2::new(a.x + r, a.y), Pos2::new(b.x - r, a.y)],
        [Pos2::new(b.x, a.y + r), Pos2::new(b.x, b.y - r)],
        [Pos2::new(b.x - r, b.y), Pos2::new(a.x + r, b.y)],
        [Pos2::new(a.x, b.y - r), Pos2::new(a.x, a.y + r)],
    ] {
        painter.extend(egui::Shape::dashed_line(&side, stroke, 4.0, 3.0));
    }
    for (c, from) in [
        (Pos2::new(a.x + r, a.y + r), 180.0_f32), (Pos2::new(b.x - r, a.y + r), 270.0),
        (Pos2::new(b.x - r, b.y - r), 0.0), (Pos2::new(a.x + r, b.y - r), 90.0),
    ] {
        let arc: Vec<Pos2> = (0..=6).map(|i| {
            let t = (from + 15.0 * i as f32).to_radians();
            c + Vec2::new(t.cos(), t.sin()) * r
        }).collect();
        painter.add(egui::Shape::line(arc, stroke));
    }
}
