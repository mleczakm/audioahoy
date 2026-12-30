use crate::settings::{new_pin, Settings};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText, Vec2};
use soundferry_core::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BG: Color32 = Color32::from_rgb(0x03, 0x19, 0x25);
const CARD: Color32 = Color32::from_rgb(0x0C, 0x28, 0x36);
const FIELD: Color32 = Color32::from_rgb(0x19, 0x3A, 0x49);
const TEXT: Color32 = Color32::from_rgb(0xE8, 0xEE, 0xF1);
const DIM: Color32 = Color32::from_rgb(0xAD, 0xC5, 0xCD);
const LAMP: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x4D);
const BAD: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x7A);

pub fn run(backend: Arc<dyn AudioBackend>) -> Result<()> {
    let set = Settings::load();
    // If the sound server refuses something at start-up, open anyway and say so.
    let (node, warning) = match Node::start(backend.clone(), set.node_config(), DEFAULT_PORT) {
        Ok(n) => (n, None),
        Err(e) => {
            let mut c = set.node_config();
            c.host.play = None;
            (Node::start(backend, c, DEFAULT_PORT)?, Some(format!("{e:#}")))
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SoundFerry")
            .with_app_id("soundferry")
            .with_inner_size([840.0, 660.0])
            .with_min_inner_size([420.0, 420.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../icon.png"))?),
        ..Default::default()
    };
    let n = node.clone();
    let r = eframe::run_native("SoundFerry", options, Box::new(move |cc| {
        style(&cc.egui_ctx);
        Ok(Box::new(App::new(n, set, warning)))
    }));
    node.shutdown();
    std::thread::sleep(Duration::from_millis(50));
    r.map_err(|e| anyhow::anyhow!("could not open the window: {e}. The 'host' and 'connect' commands work without one."))
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = CARD;
        v.override_text_color = Some(TEXT);
        v.extreme_bg_color = FIELD;
        v.selection.bg_fill = LAMP.gamma_multiply(0.45);
        v.selection.stroke.color = TEXT;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = 7.0.into();
        }
        v.widgets.inactive.weak_bg_fill = FIELD;
        v.widgets.inactive.bg_fill = FIELD;
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_rgb(0x4A, 0x60, 0x6E));
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x33, 0x45, 0x52);
        s.spacing.item_spacing = Vec2::new(10.0, 9.0);
        s.spacing.button_padding = Vec2::new(12.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        for (k, f) in s.text_styles.iter_mut() {
            f.size = match k {
                egui::TextStyle::Heading => 19.0,
                egui::TextStyle::Small => 12.5,
                _ => 15.0,
            };
        }
    });
}

struct App {
    node: Arc<Node>,
    set: Settings,
    saved: Settings,
    changed: Option<Instant>,
    sources: Vec<(CaptureSource, String)>,
    targets: Vec<(PlaybackTarget, String)>,
    refreshed: Instant,
    scanned: Option<Instant>,
    ip: String,
    error: Option<String>,
    qr: Option<(String, qrcode::QrCode)>,
    show_qr: bool,
}

/// The address other devices should use.
fn own_address() -> String {
    local_ip().map_or("no network".into(), |a| a.to_string())
}

fn card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(CARD).corner_radius(12.0).inner_margin(18.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).heading().strong());
        ui.add_space(4.0);
        body(ui);
    });
}

fn pick<T: PartialEq + Clone>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, String)]) {
    let text = options.iter().find(|o| o.0 == *value).map_or("Not connected".to_string(), |o| o.1.clone());
    egui::ComboBox::from_id_salt(id).width(ui.available_width() - 8.0).truncate().selected_text(text).show_ui(ui, |ui| {
        for (v, l) in options {
            ui.selectable_value(value, v.clone(), l);
        }
    });
}

fn meter(ui: &mut egui::Ui, peak: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), egui::Sense::hover());
    let db = 20.0 * peak.max(1e-6).log10();
    let w = ((db + 60.0) / 60.0).clamp(0.0, 1.0) * r.width();
    ui.painter().rect_filled(r, 3.0, FIELD);
    ui.painter().rect_filled(egui::Rect::from_min_size(r.min, Vec2::new(w, 6.0)), 3.0, if db > -0.5 { BAD } else { LAMP });
}

fn describe(c: &StreamCfg) -> String {
    let khz = c.rate as f32 / 1000.0;
    match c.codec {
        Codec::Opus => format!("Opus {} kbps", c.bitrate / 1000),
        Codec::Pcm16 => format!("16-bit {khz} kHz"),
        Codec::Pcm24 => format!("24-bit {khz} kHz"),
        Codec::PcmF32 => format!("32-bit float {khz} kHz"),
    }
}

impl App {
    fn new(node: Arc<Node>, set: Settings, error: Option<String>) -> Self {
        node.set_volume(set.volume);
        node.set_known(set.known.clone());
        let b = node.backend().clone();
        Self {
            saved: set.clone(), set, changed: None, sources: b.capture_sources(), targets: b.playback_targets(),
            refreshed: Instant::now(), scanned: None, ip: own_address(), error, qr: None, show_qr: false, node,
        }
    }

    fn this_computer(&mut self, ui: &mut egui::Ui) {
        card(ui, "This computer", |ui| {
            ui.label(RichText::new(&self.set.name).size(26.0).strong().color(LAMP));
            let port = self.node.port();
            let addr = if port == DEFAULT_PORT { self.ip.clone() } else { format!("{}:{port}", self.ip) };
            ui.horizontal(|ui| {
                ui.label(RichText::new("Address").color(DIM));
                ui.add(egui::Label::new(addr).selectable(true));
            });
            ui.separator();
            ui.checkbox(&mut self.set.share_on, "Others can listen to");
            ui.add_enabled_ui(self.set.share_on, |ui| pick(ui, "share", &mut self.set.share, &self.sources));
            ui.checkbox(&mut self.set.accept_on, "Others can send sound here, played on");
            ui.add_enabled_ui(self.set.accept_on, |ui| pick(ui, "play", &mut self.set.play, &self.targets));
            ui.separator();
            ui.checkbox(&mut self.set.code_on, "Ask for a code").on_hover_text("Without a code, anyone on this network can connect.");
            if self.set.code_on {
                ui.horizontal(|ui| {
                    let p = &self.set.pin;
                    let text = if p.len() == 6 { format!("{} {}", &p[..3], &p[3..]) } else { p.clone() };
                    ui.label(RichText::new(text).size(30.0).strong().color(LAMP).monospace());
                    if ui.button("New code").on_hover_text("Disconnects everyone").clicked() {
                        self.set.pin = new_pin();
                    }
                });
            }
            ui.checkbox(&mut self.set.web_on, "Let phones connect from a browser, by QR code");
            if self.set.web_on && ui.button("Show QR code").clicked() {
                self.show_qr = true;
            }
        });
    }

    fn qr_code(&mut self, ui: &mut egui::Ui) {
        let (Some(id), Some(port), Some(ip)) = (&self.set.web, self.node.status().web_port, local_ip()) else {
            ui.colored_label(BAD, "Join a network first.");
            return;
        };
        let link = id.link(ip, port);
        if self.qr.as_ref().map_or(true, |q| q.0 != link) {
            self.qr = qrcode::QrCode::with_error_correction_level(&link, qrcode::EcLevel::L).ok().map(|q| (link.clone(), q));
        }
        let Some((_, q)) = &self.qr else { return };
        let n = q.width();
        let cell = (340.0 / (n + 8) as f32).floor().max(3.0);
        let (r, _) = ui.allocate_exact_size(Vec2::splat(cell * (n + 8) as f32), egui::Sense::hover());
        ui.painter().rect_filled(r, 6.0, Color32::WHITE);
        for (i, c) in q.to_colors().into_iter().enumerate().filter(|(_, c)| *c == qrcode::Color::Dark) {
            let _ = c;
            let at = r.min + Vec2::new((i % n + 4) as f32, (i / n + 4) as f32) * cell;
            ui.painter().rect_filled(egui::Rect::from_min_size(at, Vec2::splat(cell)), 0.0, Color32::BLACK);
        }
        ui.label(RichText::new("Scan it with the phone's camera. Anyone with this code can connect, so treat it like a key.").color(DIM));
        ui.horizontal(|ui| {
            if ui.button("Done").clicked() {
                self.show_qr = false;
            }
            if ui.button("Copy link").clicked() {
                ui.ctx().copy_text(link);
            }
            if ui.button("Replace").on_hover_text("Makes a new code. Every browser has to scan it again.").clicked() {
                self.set.web = WebIdentity::generate();
            }
        });
    }

    fn other_device(&mut self, ui: &mut egui::Ui, st: &Status) {
        card(ui, "Connect to another device", |ui| {
            let busy = !matches!(st.link, LinkState::Idle | LinkState::Failed);
            ui.add_enabled_ui(!busy, |ui| {
                if st.peers.is_empty() {
                    ui.label(RichText::new("Looking for devices on this network...").color(DIM));
                }
                for p in &st.peers {
                    let text = format!("{}   {}{}", p.name, p.addr.trim_end_matches(":48800"), if p.needs_code { "   (code)" } else { "" });
                    if ui.selectable_label(self.set.addr == p.addr, text).clicked() {
                        self.set.addr = p.addr.clone();
                        if !p.needs_code {
                            self.set.addr_pin.clear();
                        }
                    }
                }
                ui.horizontal(|ui| {
                    let w = ui.available_width();
                    ui.add(egui::TextEdit::singleline(&mut self.set.addr).hint_text("Address").margin(Vec2::new(10.0, 7.0)).desired_width(w * 0.6));
                    ui.add(egui::TextEdit::singleline(&mut self.set.addr_pin).hint_text("Code").margin(Vec2::new(10.0, 7.0)).desired_width(w * 0.25));
                });
                ui.checkbox(&mut self.set.listen, "Listen to it on");
                ui.add_enabled_ui(self.set.listen, |ui| pick(ui, "output", &mut self.set.output, &self.targets));
                ui.checkbox(&mut self.set.talk, "Send it sound from");
                ui.add_enabled_ui(self.set.talk, |ui| pick(ui, "talk", &mut self.set.talk_source, &self.sources));
                let q: Vec<_> = PRESETS.iter().enumerate().map(|(i, p)| (i, p.label.to_string())).collect();
                ui.checkbox(&mut self.set.auto_switch, "If it goes away, switch to another one I've used");
                ui.label(RichText::new("Quality").color(DIM));
                pick(ui, "quality", &mut self.set.quality, &q);
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if busy {
                    if ui.button("Disconnect").clicked() {
                        self.node.disconnect();
                    }
                } else {
                    let ready = !self.set.addr.trim().is_empty() && (self.set.listen || self.set.talk);
                    let b = egui::Button::new(RichText::new("Connect").strong().color(BG)).fill(LAMP);
                    if ui.add_enabled(ready, b).clicked() {
                        self.error = self.node.connect(self.set.request()).err().map(|e| format!("{e:#}"));
                    }
                }
                let t = match st.link {
                    LinkState::Connecting => "Connecting...",
                    LinkState::Connected => "Connected",
                    LinkState::Reconnecting => "Connection lost. Trying again...",
                    _ => "",
                };
                ui.label(RichText::new(t).color(DIM));
            });
            if let Some(m) = &st.message {
                ui.colored_label(BAD, m);
            }
        });
    }

    fn live(&mut self, ui: &mut egui::Ui, st: &Status) {
        card(ui, "Sound", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Delay").color(DIM));
                for (m, l, tip) in [
                    (LatencyMode::Low, "Low", "For video, games and calls. Needs good Wi-Fi or a cable."),
                    (LatencyMode::Balanced, "Balanced", "For everyday listening."),
                    (LatencyMode::Stable, "Stable", "For music on weak Wi-Fi."),
                    (LatencyMode::Roaming, "Roaming", "For music while you walk between mesh points. Sound is 3 seconds behind."),
                ] {
                    ui.selectable_value(&mut self.set.latency, m, l).on_hover_text(tip);
                }
                ui.add_space(12.0);
                ui.label(RichText::new("Volume").color(DIM));
                if ui.add(egui::Slider::new(&mut self.set.volume, 0.0..=1.0).show_value(false)).changed() {
                    self.node.set_volume(self.set.volume);
                }
            });
            if st.sessions.is_empty() {
                ui.label(RichText::new("Nothing is connected yet.").color(DIM));
            }
            for s in &st.sessions {
                ui.separator();
                ui.label(RichText::new(if s.peer.is_empty() { &s.address } else { &s.peer }).strong());
                if let (Some(c), Some(p)) = (&s.receiving, &s.player) {
                    let mut t = format!("Receiving {}, {:.0} ms delay", describe(c), p.buffer_ms + s.rtt_ms / 2.0);
                    if p.lost > 0 {
                        t += &format!(", {} of {} packets lost", p.lost, p.packets + p.lost);
                    }
                    ui.label(RichText::new(t).color(DIM));
                    meter(ui, p.peak[0].max(p.peak[1]));
                }
                if let (Some(c), true) = (&s.sending, s.live) {
                    ui.label(RichText::new(format!("Sending {}", describe(c))).color(DIM));
                    meter(ui, s.send_peak);
                }
                if let Some(e) = &s.error {
                    ui.colored_label(BAD, e);
                }
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let st = self.node.status();
        if self.scanned.map_or(true, |t| t.elapsed() > Duration::from_secs(3)) {
            self.scanned = Some(Instant::now());
            self.node.scan();
            self.ip = own_address();
        }
        if self.refreshed.elapsed() > Duration::from_secs(5) {
            self.refreshed = Instant::now();
            self.sources = self.node.backend().capture_sources();
            self.targets = self.node.backend().playback_targets();
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(16.0)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some(e) = self.error.clone() {
                    ui.horizontal(|ui| {
                        if ui.button("Dismiss").clicked() {
                            self.error = None;
                        }
                        ui.colored_label(BAD, e);
                    });
                }
                if ui.available_width() > 640.0 {
                    ui.columns(2, |c| {
                        self.this_computer(&mut c[0]);
                        self.other_device(&mut c[1], &st);
                    });
                } else {
                    self.this_computer(ui);
                    self.other_device(ui, &st);
                }
                self.live(ui, &st);
            });
        });
        if self.show_qr && self.set.web_on {
            let shade = egui::Modal::new(egui::Id::unique("qr")).show(ui.ctx(), |ui| {
                ui.set_width(380.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Listen on a phone, without an app").heading().strong());
                    self.qr_code(ui);
                });
            });
            if shade.should_close() {
                self.show_qr = false;
            }
        }
        if st.known != self.set.known {
            self.set.known = st.known.clone();
        }
        if self.set != self.saved {
            // Wait for typing and dragging to settle before applying.
            let at = *self.changed.get_or_insert_with(Instant::now);
            if at.elapsed() > Duration::from_millis(400) {
                self.changed = None;
                self.saved = self.set.clone();
                self.set.save();
                if self.node.config() != self.set.node_config() {
                    self.error = self.node.set_config(self.set.node_config()).err().map(|e| format!("{e:#}"));
                }
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(if st.sessions.is_empty() { 250 } else { 50 }));
    }
}
