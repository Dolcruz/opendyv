mod session;
#[cfg(windows)]
mod shortcuts;

use anyhow::Result;
use eframe::egui;

use opendyv_auth::resolve_credentials;
use opendyv_platform::{
    DisplayServer, OverlayDrawable, detect_display_server,
    overlay::{OverlayStyle, normalized},
};
use opendyv_protocol::CommandPoint;
#[cfg(test)]
use opendyv_protocol::MAX_EVENT_BYTES;

use crate::runner::RunOptions;
use session::Session;

const PROMPT_ID: &str = "launcher_prompt";

struct OpenDyvGui {
    icon: egui::TextureHandle,
    prompt: String,
    session: Session,
    server: DisplayServer,
    #[cfg(windows)]
    shortcuts: Option<shortcuts::Shortcuts>,
    #[cfg(windows)]
    devices: Vec<(String, String)>,
    expanded: bool,
    annotations: bool,
    answer_open: bool,
    reveal_latest: bool,
    level: f32,
    height: f32,
    had_error: bool,
    error: Option<String>,
    revision: u64,
    drawables: Vec<OverlayDrawable>,
    last_paint: Option<(u64, PaintCounts)>,
}

impl OpenDyvGui {
    fn new(icon: egui::TextureHandle, mut options: RunOptions, ctx: &egui::Context) -> Self {
        let initial = options.initial_prompt.take();
        let server = detect_display_server();

        let mut app = Self {
            icon,
            prompt: String::new(),
            session: Session::new(options),
            server,
            #[cfg(windows)]
            shortcuts: None,
            #[cfg(windows)]
            devices: vec![],
            expanded: false,
            annotations: false,
            answer_open: false,
            reveal_latest: false,
            level: 0.,
            height: COMPACT,
            had_error: false,
            error: None,
            revision: 0,
            drawables: Vec::new(),
            last_paint: None,
        };
        if let Some(prompt) = initial {
            app.prompt = prompt;
            app.send(ctx);
        }
        app
    }

    fn send(&mut self, ctx: &egui::Context) {
        self.error = self.session.submit(ctx, Some(&self.prompt), resolve_credentials()).err().map(|e| e.to_string());
        if self.error.is_none() {
            self.prompt.clear();
        }
    }

    fn refresh_annotations(&mut self) {
        let Some((revision, items)) = self.session.overlay.snapshot_since(self.revision) else { return };
        let added = revision.wrapping_sub(self.revision) as usize;
        let latest = |item: &&OverlayDrawable| matches!(item, OverlayDrawable::Label { .. });
        if items.iter().rev().take(added).any(|item| matches!(item, OverlayDrawable::Label { .. }))
            && items.iter().rfind(latest) != self.drawables.iter().rfind(latest)
        {
            self.answer_open = !self.expanded;
            self.reveal_latest = true;
            self.annotations = true;
        } else if !items.iter().any(|item| matches!(item, OverlayDrawable::Label { .. })) {
            self.answer_open = false;
        }
        self.revision = revision;
        self.drawables = items;
    }

    fn answers(&mut self, ui: &mut egui::Ui, compact: bool) {
        use egui::{Color32, RichText};
        let mut scroll = egui::ScrollArea::vertical().id_salt(("answers", compact)).auto_shrink([false, false]);
        if std::mem::take(&mut self.reveal_latest) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            for item in self.drawables.iter().rev() {
                let OverlayDrawable::Label { text, .. } = item else { continue };
                egui::Frame::NONE.fill(Color32::from_rgb(29, 36, 51)).corner_radius(12).inner_margin(10).show(
                    ui,
                    |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Skydive").strong().color(Color32::from_rgb(100, 227, 198)));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if compact && ui.small_button("Ausblenden").clicked() {
                                    self.answer_open = false;
                                }
                                if ui.small_button("Kopieren").clicked() {
                                    ui.ctx().copy_text(text.clone());
                                }
                            });
                        });
                        ui.add_space(3.);
                        ui.add(
                            egui::Label::new(RichText::new(text).size(16.).color(Color32::WHITE))
                                .wrap()
                                .selectable(true),
                        );
                    },
                );
                if compact {
                    break;
                }
                ui.add_space(4.);
            }
            if !compact && self.drawables.iter().any(|d| !matches!(d, OverlayDrawable::Label { .. })) {
                self.canvas(ui);
            }
        });
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.add_enabled(self.ready(), egui::Button::new("Löschen").small()).clicked() {
                self.error =
                    self.session.submit(ui.ctx(), Some("/clear"), resolve_credentials()).err().map(|e| e.to_string());
            }
        });
        if self.drawables.is_empty() {
            ui.weak("Hier erscheinen Antworten und Zeichnungen.");
        } else {
            self.answers(ui, false);
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let (area, painter) =
            ui.allocate_painter(egui::vec2(ui.available_width(), ui.available_width() * 0.5), egui::Sense::hover());
        painter.rect_filled(area.rect, 6, egui::Color32::from_rgb(10, 13, 19));
        if let Some((display, _)) = self.session.view.target {
            let counts = paint_annotations(&painter, area.rect.shrink(6.0), display, &self.drawables);
            if self.last_paint != Some((self.revision, counts)) {
                self.last_paint = Some((self.revision, counts));
                tracing::debug!(
                    revision = self.revision,
                    painted = counts.in_bounds + counts.partial,
                    skipped = counts.off_canvas + counts.invalid_canvas + counts.invisible,
                    invisible = counts.invisible,
                    in_bounds = counts.in_bounds,
                    partial = counts.partial,
                    off_canvas = counts.off_canvas,
                    invalid_canvas = counts.invalid_canvas,
                    "Painted annotations"
                );
            }
        }
    }

    #[cfg(windows)]
    fn desktop_ink(&self, ctx: &egui::Context) {
        let view = &self.session.view;
        if !view.connected
            || self.session.stopping()
            || self.session.options.no_video
            || !self.drawables.iter().any(|item| !matches!(item, OverlayDrawable::Label { .. }))
        {
            return;
        }
        let (Some((frame, _)), Some(size)) = (view.target, view.desktop_size) else { return };
        let origin = match &self.session.desktop {
            Some(layout) => match layout.desktop_bounds() {
                Ok(display) => egui::pos2(display.x as f32, display.y as f32),
                Err(_) => return,
            },
            None => egui::Pos2::ZERO, // Windows places the primary display at (0, 0).
        };
        let ppp = ctx.pixels_per_point();
        let viewport = egui::ViewportBuilder::default()
            .with_title("OpenDyv Ink")
            .with_position(origin / ppp)
            .with_inner_size(size / ppp)
            .with_active(false)
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_mouse_passthrough(true);
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("desktop-ink"), viewport, |ui, class| {
            if class != egui::ViewportClass::Immediate {
                return;
            }
            let ppp = ui.ctx().pixels_per_point();
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, size / ppp);
            if let Some(actual) = ui.input(|i| i.viewport().outer_rect) {
                if (actual.min * ppp - origin).abs().max_elem() >= 1. {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::OuterPosition(origin / ppp));
                }
                if (actual.size() * ppp - size).abs().max_elem() >= 1. {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(bounds.size()));
                }
            }
            paint_annotations(ui.painter(), bounds, frame, &self.drawables);
        });
    }

    fn ready(&self) -> bool {
        !self.session.active() || (self.session.view.connected && !self.session.stopping())
    }

    fn bar(&mut self, ui: &mut egui::Ui) {
        use egui::{
            Align2, Color32 as C, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, ViewportCommand as V, pos2, vec2,
        };
        use std::sync::atomic::Ordering;
        let active = self.session.active();
        let busy = self.session.stopping();
        let view = &self.session.view;
        let connected = view.connected && !busy;
        let confirm = view.confirmation.is_some();
        let muted = self.session.microphone.muted.load(Ordering::Acquire);
        let off = self.session.options.no_audio;
        let receiving = self.session.microphone.receiving.load(Ordering::Acquire);
        let failed = self.error.is_some() || view.error.is_some();
        let dry = self.session.dry_run;
        let accent = C::from_rgb(100, 227, 198);
        let blue = C::from_rgb(123, 183, 255);
        let amber = C::from_rgb(255, 196, 112);
        let coral = C::from_rgb(255, 119, 130);
        let white = C::from_rgb(239, 244, 255);
        let dim = C::from_rgb(166, 179, 202);
        let (label, tint) = if busy {
            ("Beende…", dim)
        } else if confirm {
            ("Bestätigung", amber)
        } else if failed {
            ("Fehler", coral)
        } else if self.session.desktop.is_some() && !dry {
            (
                if connected {
                    "Alle aktiv"
                } else if active {
                    "Verbinde…"
                } else {
                    "Alle Monitore"
                },
                amber,
            )
        } else if connected && dry {
            ("Test aktiv", blue)
        } else if connected {
            ("Steuerung", accent)
        } else if active {
            ("Verbinde…", blue)
        } else if dry {
            ("Testmodus", blue)
        } else {
            ("Bereit", dim)
        };
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.), Sense::hover());
        let p = ui.painter().clone();
        let at = |x: f32, y: f32| bar.left_center() + vec2(x, y);
        let drag = ui.interact(Rect::from_min_max(bar.min, at(222., 22.)), ui.scope_id().with("drag"), Sense::drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(V::StartDrag);
        }
        p.image(
            self.icon.id(),
            Rect::from_center_size(at(23., 0.), vec2(34., 34.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            C::WHITE,
        );
        p.text(at(51., -9.), Align2::LEFT_CENTER, "OpenDyv", FontId::proportional(17.), white);
        p.circle_filled(at(55., 10.), 3., tint);
        p.text(at(64., 10.), Align2::LEFT_CENTER, label, FontId::proportional(12.), tint);
        let mic = &self.session.microphone;
        if connected && !off && !muted {
            self.level = (self.level * 0.78).max(mic.take_peak().sqrt());
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(1. / 30.));
        } else {
            self.level = 0.;
            mic.take_peak();
        }
        let wave = if muted || off {
            C::from_gray(85)
        } else if connected {
            accent
        } else {
            blue
        };
        for (i, h) in [3., 6., 10., 5., 9., 14., 7., 4., 11., 7., 5., 9., 4., 6., 3.].into_iter().enumerate() {
            let half = if muted || off {
                1.
            } else if connected {
                1. + h * self.level * 1.5
            } else {
                h * 0.64
            };
            let x = 151. + 4.5 * i as f32;
            p.line_segment([at(x, -half), at(x, half)], Stroke::new(2.4, wave));
        }
        let hit = |id: &str, x: f32, w: f32, tip: &str| {
            let rect = Rect::from_center_size(at(x, 0.), vec2(w, 36.));
            ui.interact(rect, ui.scope_id().with(id), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip)
        };
        let audio = hit(
            "mic",
            242.,
            36.,
            if off {
                "Audio deaktiviert"
            } else if muted {
                "Mikrofon einschalten"
            } else if connected && !receiving {
                "Noch kein Mikrofonsignal"
            } else {
                "Mikrofon stummschalten"
            },
        );
        let hover = C::from_rgb(55, 65, 85);
        let tile = C::from_rgb(35, 42, 57);
        p.rect_filled(audio.rect, 18, if audio.hovered() { hover } else { tile });
        let mic_tint = if off {
            dim
        } else if muted {
            coral
        } else if connected && !receiving {
            amber
        } else {
            white
        };
        let stroke = Stroke::new(1.6, mic_tint);
        p.rect_stroke(Rect::from_center_size(at(242., -3.), vec2(7., 12.)), 4, stroke, StrokeKind::Middle);
        p.add(egui::Shape::line(
            (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI * i as f32 / 16.;
                    at(242. + 7. * a.cos(), 7. * a.sin())
                })
                .collect(),
            stroke,
        ));
        p.line_segment([at(242., 7.), at(242., 10.)], stroke);
        if muted || off {
            let slash = [at(233., -9.), at(251., 9.)];
            p.line_segment(slash, Stroke::new(4., tile));
            p.line_segment(slash, stroke);
        }
        if audio.clicked() && !off {
            mic.muted.store(!muted, Ordering::Release);
        }
        let action = hit(
            if active { "stop" } else { "start" },
            321.,
            104.,
            if active {
                "Sitzung beenden · Esc im Fenster"
            } else if dry {
                "Bildschirm teilen, Eingaben simulieren"
            } else {
                "Bildschirm teilen und Steuerung erlauben"
            },
        );
        let bg = if busy {
            dim
        } else if active {
            coral
        } else {
            accent
        };
        let ink = C::from_rgb(10, 24, 33);
        p.rect_filled(action.rect, 18, if action.hovered() { bg.gamma_multiply(0.87) } else { bg });
        if active {
            p.rect_filled(Rect::from_center_size(at(296., 0.), vec2(10., 10.)), 2, ink);
        } else {
            p.add(egui::Shape::convex_polygon(vec![at(289., -6.), at(289., 6.), at(299., 0.)], ink, Stroke::NONE));
        }
        p.text(
            at(331., 0.),
            Align2::CENTER_CENTER,
            if active { "Stopp" } else { "Starten" },
            FontId::proportional(15.),
            ink,
        );
        let more = hit("more", 399., 36., "Eingabe und Details");
        if more.hovered() || self.expanded {
            p.rect_filled(more.rect, 18, tile);
        }
        let sign = if self.expanded || confirm { -1. } else { 1. };
        p.add(egui::Shape::line(
            vec![at(394., -2. * sign), at(399., 3. * sign), at(404., -2. * sign)],
            Stroke::new(1.8, white),
        ));
        if more.clicked() && !confirm {
            self.expanded = !self.expanded;
            self.reveal_latest = self.expanded;
        }
        let close = hit("close", 436., 32., "OpenDyv schließen");
        if close.hovered() {
            p.rect_filled(close.rect, 16, tile);
        }
        for d in [-5., 5.] {
            p.line_segment([at(431., d), at(441., -d)], Stroke::new(1.6, dim));
        }
        if close.clicked() {
            ui.ctx().send_viewport_cmd(V::Close);
        }
        if action.clicked() && !busy {
            if active {
                self.session.stop();
            } else {
                self.error = self.session.submit(ui.ctx(), None, resolve_credentials()).err().map(|e| e.to_string());
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        use egui::{Color32 as C, RichText as R, vec2};
        let active = self.session.active();
        let accent = C::from_rgb(100, 227, 198);
        if let Some(request) = &self.session.view.confirmation {
            ui.push_id(std::sync::Arc::as_ptr(request), |ui| {
                ui.heading("Aktion erlauben?");
                ui.add_space(8.);
                egui::ScrollArea::vertical().max_height(150.).show(ui, |ui| {
                    ui.label(&request.prompt);
                });
                ui.add_space(10.);
                ui.horizontal(|ui| {
                    if ui.add_sized([115., 34.], egui::Button::new("Ablehnen").corner_radius(10)).clicked() {
                        request.answer(false);
                    }
                    if ui
                        .add_sized(
                            [155., 34.],
                            egui::Button::new(R::new("Einmal erlauben").color(C::BLACK)).fill(accent).corner_radius(10),
                        )
                        .clicked()
                    {
                        request.answer(true);
                    }
                });
            });
            return;
        }
        ui.horizontal(|ui| {
            let width = ui.available_width() - 96.;
            let resp = ui
                .allocate_ui(egui::vec2(width, 42.), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(PROMPT_ID)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.prompt)
                                    .id(egui::Id::unique(PROMPT_ID))
                                    .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
                                    .hint_text("Was soll Skydive tun?")
                                    .margin(egui::Margin::symmetric(10, 6))
                                    .desired_rows(1)
                                    .desired_width(f32::INFINITY),
                            )
                        })
                        .inner
                })
                .inner;
            let ready = self.ready();
            let send = ui.add_enabled(
                ready && !self.prompt.trim().is_empty(),
                egui::Button::new("Senden").min_size(vec2(80., 36.)).corner_radius(10),
            );
            if send.clicked()
                || (ready
                    && resp.has_focus()
                    && ui.input(|i| {
                        i.events.iter().any(|event| {
                            matches!(event,
                                egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
                                    if modifiers.is_none()
                            )
                        })
                    }))
            {
                self.send(ui.ctx());
            }
        });
        ui.add_space(9.);
        ui.horizontal(|ui| {
            ui.add_enabled(self.session.can_change_mode(), egui::Checkbox::new(&mut self.session.dry_run, "Testmodus"))
                .on_hover_text("Simuliert Maus und Tastatur. Bildschirm und Audio werden weiterhin geteilt.");
            #[cfg(windows)]
            if !self.session.options.no_video {
                let mut all = self.session.desktop.is_some();
                if ui
                    .add_enabled(!active, egui::Checkbox::new(&mut all, "Alle Bildschirme"))
                    .on_hover_text("Teilt alle angeschlossenen Monitore. Ohne Haken nur den Hauptbildschirm.")
                    .changed()
                {
                    if all {
                        match opendyv_platform::list_displays_detailed()
                            .and_then(|layout| layout.desktop_bounds().map(|_| layout))
                        {
                            Ok(layout) => {
                                self.session.desktop = Some(layout);
                                self.error = None;
                            }
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    } else {
                        self.session.desktop = None;
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let opts = &self.session.options;
                let video = if opts.no_video { "Video aus".into() } else { format!("{} FPS", opts.fps.max(1)) };
                ui.weak(format!("{:?}   ·   {}", self.server, video));
            });
        });
        #[cfg(windows)]
        if !self.session.options.no_audio {
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.label("Mikrofon");
                let mut chosen = self.session.microphone.device_id.lock().unwrap();
                let name = match chosen.as_ref() {
                    None => "Windows-Standard",
                    Some(id) => self.devices.iter().find(|d| &d.0 == id).map_or("Nicht verfügbar", |d| d.1.as_str()),
                };
                ui.add_enabled_ui(!active, |ui| {
                    egui::ComboBox::from_id_salt("mic_in").width(338.).selected_text(name).show_ui(ui, |ui| {
                        ui.selectable_value(&mut *chosen, None, "Windows-Standard");
                        for (id, name) in &self.devices {
                            ui.selectable_value(&mut *chosen, Some(id.clone()), name);
                        }
                    });
                });
            });
        }
        ui.add_space(7.);
        let view = &self.session.view;
        if let Some(err) = view.error.as_ref().or(self.error.as_ref()) {
            egui::ScrollArea::vertical().id_salt("errors").max_height(64.).show(ui, |ui| {
                ui.colored_label(C::LIGHT_RED, err);
            });
        } else if active && !view.status.is_empty() {
            ui.add(egui::Label::new(R::new(&view.status).color(accent)).truncate()).on_hover_text(&view.status);
        } else {
            let sharing = match (
                self.session.options.no_video,
                self.session.options.no_audio
                    || self.session.microphone.muted.load(std::sync::atomic::Ordering::Acquire),
            ) {
                (false, false) => "Bildschirm und Mikrofon",
                (false, true) => "Bildschirm",
                (true, false) => "Mikrofon",
                (true, true) => "Keine Medien",
            };
            let mode = if self.session.dry_run { "ohne Eingaben" } else { "mit Steuerung" };
            ui.weak(format!("{} · {mode} · {sharing}", if active { "Sitzung" } else { "Beim Start" }));
        }
        ui.add_space(9.);
        ui.separator();
        ui.add_space(6.);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.annotations, false, "Aktivität");
            ui.selectable_value(&mut self.annotations, true, "Markierungen");
        });
        ui.add_space(5.);
        if self.annotations {
            self.preview(ui);
        } else if view.log.is_empty() {
            #[cfg(windows)]
            if let Some(keys) = &self.shortcuts {
                ui.add_space(8.);
                for (label, key, registered) in [
                    ("Texteingabe öffnen", "Strg + Alt + F9", keys.focus),
                    ("Sitzung stoppen", "Strg + Alt + F10", keys.stop),
                ] {
                    ui.horizontal(|ui| {
                        ui.weak(label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if registered {
                                ui.label(R::new(key).size(13.).color(accent));
                            } else {
                                ui.colored_label(C::LIGHT_RED, "Tastenkürzel belegt");
                            }
                        });
                    });
                    ui.add_space(4.);
                }
            }
            ui.weak("Zum Verschieben am Logo ziehen.");
        } else {
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                for line in &view.log {
                    let (label, result) = activity(line);
                    ui.horizontal(|ui| {
                        let dot = match result {
                            Some(true) => accent,
                            Some(false) => C::LIGHT_RED,
                            None => C::from_rgb(123, 183, 255),
                        };
                        let (area, _) = ui.allocate_exact_size(vec2(9., 20.), egui::Sense::hover());
                        ui.painter().circle_filled(area.center(), 3., dot);
                        ui.add(egui::Label::new(R::new(label).size(13.)).truncate()).on_hover_text(line);
                        if let Some(ok) = result {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let status = if !ok {
                                    line.split_once(" -> ok=false · ").map_or("Fehlgeschlagen", |(_, reason)| reason)
                                } else if view.simulated {
                                    "Simuliert"
                                } else {
                                    "OK"
                                };
                                ui.label(R::new(status).size(12.).color(dot));
                            });
                        }
                    });
                }
            });
        }
    }
}

// Keep the command receipt available on hover, including unrecognized future commands.
fn activity(line: &str) -> (&str, Option<bool>) {
    match line {
        "Prompt sent" => return ("Auftrag gesendet", None),
        "Annotations cleared" => return ("Markierungen gelöscht", None),
        "Confirmation simulated (dry run)" => return ("Bestätigung simuliert", None),
        _ => {}
    }
    let Some((kind, status)) =
        line.strip_prefix("[cmd #").and_then(|s| s.split_once("] ")).and_then(|(_, s)| s.split_once(" -> ok="))
    else {
        return (line, None);
    };
    let ok = match status.split_whitespace().next() {
        Some("true") => true,
        Some("false") => false,
        _ => return (line, None),
    };
    let name = match kind {
        "ink" => "Markierung",
        "move" => "Maus bewegen",
        "click" => "Klicken",
        "drag" => "Ziehen",
        "scroll" => "Scrollen",
        "press" => "Taste drücken",
        "hold" => "Taste halten",
        "release" => "Taste loslassen",
        "hotkey" => "Tastenkombination",
        "text" => "Text eingeben",
        "inspect" if status == "true (detail)" => "Detailansicht",
        "inspect" => "Bildschirm prüfen",
        "confirm" => "Bestätigung",
        "wait" | "sleep" => "Warten",
        "hangup" | "stop" => "Sitzung beenden",
        _ => kind,
    };
    (name, Some(ok))
}

fn color(value: &str) -> egui::Color32 {
    match value.trim() {
        "none" | "transparent" => egui::Color32::TRANSPARENT,
        hex => egui::Color32::from_hex(hex).unwrap_or(egui::Color32::from_rgb(56, 189, 248)),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PaintCounts {
    in_bounds: usize,
    partial: usize,
    off_canvas: usize,
    invalid_canvas: usize,
    invisible: usize,
}

fn path_intersects(path: &egui::epaint::PathShape, clip: egui::Rect) -> bool {
    let clip = clip.expand(path.stroke.width * 0.5);
    path.points.array_windows().any(|&[a, b]| {
        let normal = (b - a).rot90();
        clip.intersects(egui::Rect::from_two_pos(a, b))
            && (clip.center() - a).dot(normal).abs() <= clip.size().dot(normal.abs()) * 0.5
    })
}

fn intersects_clip(shape: &egui::Shape, clip: egui::Rect) -> bool {
    match shape {
        egui::Shape::Path(path) => path_intersects(path, clip),
        egui::Shape::Rect(rect) => {
            rect.fill != egui::Color32::TRANSPARENT || !rect.rect.shrink(rect.stroke.width * 0.5).contains_rect(clip)
        }
        egui::Shape::Circle(circle) => {
            let half_width = if circle.stroke.is_empty() { 0.0 } else { circle.stroke.width * 0.5 };
            let farthest = (clip.center() - circle.center).abs() + clip.size() * 0.5;
            clip.distance_to_pos(circle.center) <= circle.radius + half_width
                && (circle.fill != egui::Color32::TRANSPARENT || farthest.length() >= circle.radius - half_width)
        }
        _ => true,
    }
}

fn paint_annotations(
    painter: &egui::Painter,
    bounds: egui::Rect,
    display: egui::Vec2,
    items: &[OverlayDrawable],
) -> PaintCounts {
    let mut counts = PaintCounts::default();
    if !bounds.is_positive() || !bounds.is_finite() || !display.is_finite() || display.min_elem() <= 0.0 {
        counts.invalid_canvas = items.len();
        return counts;
    }
    let scale = (bounds.size() / display).min_elem();
    let canvas = egui::Rect::from_center_size(bounds.center(), display * scale);
    let painter = painter.with_clip_rect(canvas);
    let clip = painter.clip_rect();
    let point = |p: &CommandPoint, unit: bool| {
        let pos = egui::vec2(p.x as f32, p.y as f32);
        canvas.min + if unit { pos * canvas.size() } else { pos * scale }
    };
    let stroke = |width: f64, value: &str| {
        egui::Stroke::new((width as f32 * scale).clamp(1.0, canvas.size().max_elem().max(1.0)), color(value))
    };
    let paints = |style: &OverlayStyle| {
        let fill = style.fill.as_deref().map(color).unwrap_or(egui::Color32::TRANSPARENT);
        let edge = style.stroke.as_deref().map(|s| stroke(style.width, s)).unwrap_or(egui::Stroke::NONE);
        (fill, edge)
    };
    for item in items {
        let shape = match item {
            OverlayDrawable::Rect { origin, normalized_origin, width, height, style, .. } => {
                let normalized_size = *normalized_origin && *width <= 1.0 && *height <= 1.0;
                let size = egui::vec2(*width as f32, *height as f32);
                let size = if normalized_size { size * canvas.size() } else { size * scale };
                let rect = egui::Rect::from_min_size(point(origin, *normalized_origin), size);
                let (fill, edge) = paints(style);
                egui::Shape::Rect(egui::epaint::RectShape::new(rect, 0, fill, edge, egui::StrokeKind::Middle))
            }
            OverlayDrawable::Circle { center, radius, style, .. } => {
                let unit = normalized(center);
                let radius_scale = if unit && *radius <= 1.0 { canvas.size().min_elem() } else { scale };
                let (fill, edge) = paints(style);
                egui::Shape::Circle(egui::epaint::CircleShape {
                    center: point(center, unit),
                    radius: *radius as f32 * radius_scale,
                    fill,
                    stroke: edge,
                })
            }
            OverlayDrawable::Polyline { points, color, width, .. } => {
                let unit = points.iter().all(normalized);
                let pen = stroke(*width, color);
                let mut projected: Vec<_> = points.iter().map(|p| point(p, unit)).collect();
                projected.dedup();
                if let [p] = projected.as_slice() {
                    egui::Shape::circle_filled(*p, pen.width / 2.0, pen.color)
                } else {
                    egui::Shape::line(projected, pen)
                }
            }
            OverlayDrawable::Label { at, color: value, .. } => {
                egui::Shape::circle_filled(point(at, normalized(at)), 3., color(value))
            }
        };
        let extent = shape.visual_bounding_rect();
        if !extent.is_positive()
            || matches!(&shape, egui::Shape::Circle(c) if c.fill == egui::Color32::TRANSPARENT && c.stroke.is_empty())
        {
            counts.invisible += 1;
            continue;
        }
        if !clip.intersects(extent) {
            counts.off_canvas += 1;
            continue;
        }
        if clip.contains_rect(extent) {
            counts.in_bounds += 1;
        } else if !intersects_clip(&shape, clip) {
            counts.off_canvas += 1;
            continue;
        } else {
            counts.partial += 1;
        }
        painter.add(shape);
    }
    counts
}

const WIDTH: f32 = 478.;
const ANSWER: f32 = 210.;
const COMPACT: f32 = 66.;
const EXPANDED: f32 = 396.;

fn launcher_viewport(server: DisplayServer) -> egui::ViewportBuilder {
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([WIDTH, COMPACT])
        .with_resizable(false)
        .with_decorations(false)
        .with_title("opendyv - Skydive Launcher");
    match server {
        DisplayServer::Wayland | DisplayServer::Headless => viewport,
        DisplayServer::X11 => viewport.with_always_on_top(),
        _ => viewport.with_transparent(true).with_always_on_top(),
    }
}

impl eframe::App for OpenDyvGui {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.session.poll(ctx);
        self.refresh_annotations();
        #[cfg(windows)]
        if let Some(keys) = &self.shortcuts {
            if keys.take_stop() {
                self.session.stop();
            }
            if keys.take_focus() && self.session.view.confirmation.is_none() {
                self.expanded = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.memory_mut(|m| m.request_focus(egui::Id::unique(PROMPT_ID)));
            }
        }
        let failed = self.session.view.error.is_some() || self.error.is_some();
        if failed && !self.had_error {
            self.expanded = true;
        }
        self.had_error = failed;
        if self.expanded {
            self.answer_open = false;
        }
        let h = if self.expanded || self.session.view.confirmation.is_some() {
            EXPANDED
        } else if self.answer_open {
            ANSWER
        } else {
            COMPACT
        };
        if h != self.height {
            #[cfg(windows)]
            if h == EXPANDED && !self.session.active() {
                self.devices = opendyv_platform::audio::microphone_devices();
            }
            self.height = h;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(WIDTH, h)));
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.session.stop();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        use egui::Color32 as C;
        #[cfg(windows)]
        self.desktop_ink(ui.ctx());
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(C::from_rgb(17, 21, 31))
                    .corner_radius(if self.height == COMPACT { 32 } else { 22 })
                    .stroke(egui::Stroke::new(1., C::from_rgb(60, 70, 91)))
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ui, |ui| {
                self.bar(ui);
                if self.height == ANSWER {
                    self.answers(ui, true);
                } else if self.height == EXPANDED {
                    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8., 5.);
                        self.controls(ui);
                    });
                }
            });
    }
}

pub fn launch_gui(session_options: RunOptions) -> Result<()> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon.png"))?;
    let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    let options = eframe::NativeOptions {
        viewport: launcher_viewport(detect_display_server()).with_icon(icon),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "opendyv",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            if let Some(window) = cc.winit_window() {
                use winit::platform::windows::WindowExtWindows;
                window.set_undecorated_shadow(false);
            }
            let ctx = &cc.egui_ctx;
            let mut visuals = egui::Visuals::dark();
            visuals.override_text_color = Some(egui::Color32::from_rgb(230, 235, 247));
            visuals.weak_text_color = Some(egui::Color32::from_rgb(164, 177, 201));
            visuals.extreme_bg_color = egui::Color32::from_rgb(28, 35, 50);
            visuals.selection.bg_fill = egui::Color32::from_rgb(39, 74, 102);
            visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(42, 52, 72);
            visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
            ctx.set_visuals(visuals);
            if let Some(size) = ctx.input(|i| i.viewport().monitor_size) {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    ((size.x - WIDTH) / 2.).max(0.),
                    16.,
                )));
            }
            let filtering = egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
            let texture = cc.egui_ctx.load_texture("opendyv", image, filtering);
            let app = OpenDyvGui::new(texture, session_options, &cc.egui_ctx);
            #[cfg(windows)]
            let app = OpenDyvGui { shortcuts: shortcuts::Shortcuts::register(ctx.clone()), ..app };
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("failed to start GUI: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use egui::{Color32, Event, Key, Modifiers, Rect, Shape, Stroke, epaint::color::ColorMode, pos2, vec2};
    use opendyv_platform::{DesktopCommandExecutor, DisplayInfo, ExecutorConfig, OverlayState};
    use opendyv_protocol::{CommandBody, CommandExecutionResult, CommandKind};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn activity_preserves_failures_and_unknown_lines() {
        assert_eq!(activity("[cmd #44] confirm -> ok=false"), ("Bestätigung", Some(false)));
        assert_eq!(activity("[cmd #3] inspect -> ok=true"), ("Bildschirm prüfen", Some(true)));
        assert_eq!(activity("[cmd #4] inspect -> ok=true (detail)"), ("Detailansicht", Some(true)));
        assert_eq!(activity("Safety: stopped"), ("Safety: stopped", None));
    }

    fn launcher() -> (egui::Context, OpenDyvGui) {
        let crate::Commands::Gui(args) =
            crate::Cli::try_parse_from(["opendyv", "gui", "--dry-run", "--no-video", "--no-audio"]).unwrap().command
        else {
            unreachable!()
        };
        let ctx = egui::Context::default();
        let icon = ctx.load_texture("icon", egui::ColorImage::filled([1, 1], Color32::WHITE), Default::default());
        let app = OpenDyvGui::new(icon, args.into(), &ctx);
        (ctx, app)
    }

    fn input(ctx: &egui::Context, app: &mut OpenDyvGui, events: Vec<Event>) {
        let input = egui::RawInput { events, ..Default::default() };
        ctx.run_ui(input, |ui| app.controls(ui)).textures_delta.clear();
        assert!(!app.session.active());
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    #[test]
    fn paste_edits_only_the_focused_prompt_at_the_caret_or_selection() {
        let (ctx, mut app) = launcher();
        input(&ctx, &mut app, vec![Event::Paste("ignored".into())]);
        assert!(app.prompt.is_empty());
        let id = egui::Id::unique(PROMPT_ID);
        ctx.memory_mut(|m| m.request_focus(id));
        input(&ctx, &mut app, vec![Event::Text("a!".into()), key(Key::ArrowLeft, Modifiers::NONE)]);
        input(&ctx, &mut app, vec![Event::Paste("é\n界".into())]);
        assert_eq!(app.prompt, "aé\n界!");
        input(&ctx, &mut app, vec![key(Key::ArrowLeft, Modifiers::SHIFT), Event::Paste("🌐".into())]);
        assert_eq!(app.prompt, "aé\n🌐!");
        assert!(ctx.memory(|m| m.has_focus(id)));
        assert!(app.error.is_none());
    }

    #[test]
    fn pasted_command_waits_for_enter() {
        let (ctx, mut app) = launcher();
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(PROMPT_ID)));
        input(&ctx, &mut app, vec![Event::Paste("/clear\n".into())]);
        assert_eq!(app.prompt, "/clear\n");
        input(&ctx, &mut app, vec![key(Key::Enter, Modifiers::NONE)]);
        assert!(app.prompt.is_empty());
        assert!(app.error.is_none());
    }

    #[test]
    fn oversized_paste_stays_intact_for_editing() {
        let (ctx, mut app) = launcher();
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(PROMPT_ID)));
        let text = "a".repeat(MAX_EVENT_BYTES) + "é界!";
        input(&ctx, &mut app, vec![Event::Paste(text.clone())]);
        assert_eq!(app.prompt, text);
        input(&ctx, &mut app, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(app.error.as_deref(), Some("Text zu lang für eine Nachricht. Bitte kürzen oder aufteilen."));
        assert_eq!(app.prompt, text);
    }

    #[test]
    fn fast_multiline_input_is_ordered_and_shift_enter_does_not_send() {
        let (ctx, mut app) = launcher();
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique(PROMPT_ID)));
        let mut events: Vec<_> = "Äß🌐".repeat(100).chars().map(|c| Event::Text(c.to_string())).collect();
        events.push(key(Key::Enter, Modifiers::SHIFT));
        events.push(Event::Text("Ende".into()));
        input(&ctx, &mut app, events);
        assert_eq!(app.prompt, "Äß🌐".repeat(100) + "\nEnde");
    }

    fn render(state: &OverlayState) -> Vec<Shape> {
        render_with_counts(state).1
    }

    fn render_with_counts(state: &OverlayState) -> (PaintCounts, Vec<Shape>) {
        let mut counts = PaintCounts::default();
        let bounds = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 200.0));
        let canvas = Rect::from_min_size(pos2(10.0, 70.0), vec2(200.0, 100.0));
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            counts = paint_annotations(ui.painter(), bounds, vec2(400.0, 200.0), &state.snapshot());
        });
        output.textures_delta.clear();
        let shapes = output
            .shapes
            .into_iter()
            .map(|item| {
                assert_eq!(item.clip_rect, canvas);
                item.shape
            })
            .collect();
        (counts, shapes)
    }

    fn dry_executor(overlay: Arc<OverlayState>) -> DesktopCommandExecutor {
        let display = DisplayInfo {
            id: 0,
            name: "Synthetic".into(),
            x: 0,
            y: 0,
            width: 400,
            height: 200,
            scale_factor: 1.0,
            is_primary: true,
        };
        DesktopCommandExecutor::new(ExecutorConfig { display, dry_run: true, force_backend: None }, overlay).unwrap()
    }

    async fn execute(executor: &DesktopCommandExecutor, command: serde_json::Value) -> CommandExecutionResult {
        executor.execute("synthetic", &serde_json::from_value(command).unwrap()).await
    }

    #[tokio::test]
    async fn dry_run_text_ink_paints_at_the_first_anchor_and_clears() {
        let state = Arc::new(OverlayState::new());
        let executor = dry_executor(state.clone());
        let result =
            execute(&executor, json!({"type":"computer.ink","tool":"text1","points":[[10,20]],"text":"test"})).await;
        assert!(result.ok);
        assert_eq!(result.output.as_deref(), Some("overlay_updated"));
        let (revision, items) = state.snapshot_since(0).unwrap();
        assert_eq!(revision, 1);
        assert!(matches!(items.as_slice(), [OverlayDrawable::Label { at, text, .. }]
            if *at == CommandPoint { x: 10.0, y: 20.0 } && text == "test"));
        let shapes = render(&state);
        let [Shape::Circle(label)] = shapes.as_slice() else { panic!("expected text ink") };
        assert_eq!(label.center, pos2(15.0, 80.0));

        let result = execute(
            &executor,
            json!({"type":"ink","drawing_id":"sample","ink":{
            "tool":"text1","gesture":"down","points":[{"x":0.25,"y":0.75},{"x":0.5,"y":0.5}],
            "color":"#0f0","text":"second"}}),
        )
        .await;
        assert!(result.ok);
        let (revision, items) = state.snapshot_since(revision).unwrap();
        assert_eq!(revision, 2);
        assert!(
            matches!(&items[1], OverlayDrawable::Label {id: Some(id), color, ..} if id == "sample" && color == "#0f0")
        );
        let shapes = render(&state);
        let [_, Shape::Circle(label)] = shapes.as_slice() else { panic!("expected second label") };
        assert_eq!(label.center, pos2(60.0, 145.0));
        assert_eq!(label.fill, Color32::GREEN);

        let result = execute(&executor, json!({"type":"annotations.clear"})).await;
        assert!(result.ok);
        assert_eq!(result.output.as_deref(), Some("annotations_cleared"));
        assert_eq!(state.snapshot_since(revision), Some((3, vec![])));
        assert!(render(&state).is_empty());
    }

    #[tokio::test]
    async fn crossing_strokes_erase_only_touched_objects_in_frame_space() {
        let state = Arc::new(OverlayState::new());
        let executor = dry_executor(state.clone()).with_video_frame(1280, 720);
        for y in [0.5, 0.9] {
            assert!(execute(&executor, json!({"type":"ink","tool":"pen","points":[[0.1,y],[0.9,y]]})).await.ok);
        }
        assert!(execute(&executor, json!({"type":"ink","tool":"eraser","points":[[640,100],[640,500]]})).await.ok);
        assert!(matches!(state.snapshot().as_slice(),[OverlayDrawable::Polyline{points,..}] if points[0].y == 0.9));
        assert!(execute(&executor, json!({"type":"ink","tool":"eraser","points":[[640,100]]})).await.ok);
        assert_eq!(state.snapshot().len(), 1);
        assert!(execute(&executor, json!({"type":"ink","tool":"eraser","points":[[0.5,0.9]]})).await.ok);
        assert!(state.snapshot().is_empty());
    }

    #[tokio::test]
    async fn eraser_distinguishes_hollow_and_filled_geometry() {
        let state = Arc::new(OverlayState::new());
        let executor = dry_executor(state.clone()).with_video_frame(1280, 720);
        for cmd in [
            json!({"type":"circle","center":{"x":100,"y":100},"radius":40}),
            json!({"type":"fill","origin":{"x":70,"y":70},"size":[60,60]}),
            json!({"type":"ink","tool":"eraser","size":40,"points":[[98,100],[102,100]]}),
        ] {
            assert!(execute(&executor, cmd).await.ok);
        }
        assert!(matches!(state.snapshot().as_slice(), [OverlayDrawable::Circle { .. }]));
        assert!(execute(&executor, json!({"type":"ink","tool":"eraser","points":[[90,100],[150,100]]})).await.ok);
        assert!(state.snapshot().is_empty());
    }

    #[tokio::test]
    async fn dry_run_pen_ink_paints_paths_and_dots() {
        let state = Arc::new(OverlayState::new());
        let executor = dry_executor(state.clone());
        for command in [
            json!({"type":"computer.ink","tool":"pen","points":[[10,20],[60,80]]}),
            json!({"type":"computer.ink","tool":"pen7","points":[[0.25,0.5],[0.75,0.25]]}),
            json!({"type":"computer.ink","tool":"pen","gesture":"down","points":[[100,50]]}),
            json!({"type":"computer.ink","tool":"pen","points":[[100,50],[100,50]]}),
        ] {
            let result = execute(&executor, command).await;
            assert!(result.ok);
            assert_eq!(result.output.as_deref(), Some("overlay_updated"));
        }
        assert!(state.snapshot().iter().all(|item| matches!(item, OverlayDrawable::Polyline { .. })));
        let shapes = render(&state);
        let [Shape::Path(pixel), Shape::Path(unit), Shape::Circle(dot), Shape::Circle(stationary)] = shapes.as_slice()
        else {
            panic!("expected two paths and two dots")
        };
        assert_eq!(pixel.points, [pos2(15.0, 80.0), pos2(40.0, 110.0)]);
        assert_eq!(unit.points, [pos2(60.0, 120.0), pos2(160.0, 95.0)]);
        assert_eq!(dot.center, pos2(60.0, 95.0));
        assert_eq!(stationary, dot);
    }

    #[tokio::test]
    async fn dry_run_separates_gestures_from_rejected_drawings_without_advancing_revision() {
        let state = Arc::new(OverlayState::new());
        let executor = dry_executor(state.clone());
        for gesture in ["lift", "move", "hold", "on", "off"] {
            let result =
                execute(&executor, json!({"type":"ink","tool":"pen","gesture":gesture,"points":[[10,20]]})).await;
            assert!(result.ok);
            assert_eq!(result.output.as_deref(), Some("non_drawing"));
        }
        let missing = executor.execute("missing", &CommandBody::empty(CommandKind::Ink)).await;
        assert!(!missing.ok);
        assert_eq!(missing.output.as_deref(), Some("malformed_drawing"));
        assert_eq!(missing.error.as_deref(), Some("missing ink body"));
        for (command, reason) in [
            (json!({"type":"ink","tool":"pen","points":[]}), "missing drawing points"),
            (json!({"type":"ink","tool":"text1","text":"sample"}), "missing drawing points"),
            (json!({"type":"ink","tool":"text1","points":[[1,2]]}), "missing label text"),
            (json!({"type":"ink","tool":"text1","points":[[1,2]],"text":""}), "missing label text"),
            (json!({"type":"ink","tool":"pen","points":[[1,2],[1e25,3]]}), "invalid drawing point"),
            (json!({"type":"ink","tool":"pen","points":[[1,2]],"size":-1}), "invalid drawing dimensions"),
            (
                json!({"type":"ink","tool":"text1","text":"sample","points":[[1,2]],"size":0}),
                "invalid drawing dimensions",
            ),
            (json!({"type":"ink","tool":"pen","points":[[1,2]],"size":"bad"}), "invalid drawing dimensions"),
            (json!({"type":"rect","size":[4,0]}), "invalid drawing dimensions"),
            (json!({"type":"circle","center":{"x":1,"y":2},"radius":-3}), "invalid drawing dimensions"),
        ] {
            let result = execute(&executor, command).await;
            assert!(!result.ok);
            assert_eq!(result.output.as_deref(), Some("malformed_drawing"));
            assert_eq!(result.error.unwrap(), reason);
        }
        for tool in ["bg", "selection"] {
            let result = execute(&executor, json!({"type":"ink","tool":tool,"points":[[10,20]]})).await;
            assert!(!result.ok);
            assert_eq!(result.output.as_deref(), Some("unsupported_drawing"));
            assert_eq!(result.error.unwrap(), "unsupported ink tool");
        }
        for gesture in ["copy", "cut", "paste"] {
            let result = execute(&executor, json!({"type":"ink","tool":"pen","gesture":gesture})).await;
            assert!(!result.ok);
            assert!(result.error.unwrap().ends_with("unsupported ink gesture"));
        }
        for kind in ["platter", "arc", "angle"] {
            let result = execute(&executor, json!({"type":kind})).await;
            assert!(!result.ok);
            assert!(result.error.unwrap().ends_with("unsupported drawing kind"));
        }
        let mut invalid: CommandBody =
            serde_json::from_value(json!({"type":"ink","tool":"text1","points":[[1,2]],"text":"sample"})).unwrap();
        invalid.ink.as_mut().unwrap().points[0].y = f64::NAN;
        let result = executor.execute("bad", &invalid).await;
        assert!(!result.ok);
        assert!(result.error.unwrap().ends_with("invalid drawing point"));
        assert!(state.snapshot_since(0).is_none());
        assert!(render(&state).is_empty());
    }

    #[tokio::test]
    async fn dry_run_launcher_reports_clipping_once_per_revision_without_payloads() {
        let (_guard, logs) = crate::runner::tests::capture_logs();
        let (ctx, mut app) = launcher();
        app.session.view.target = Some((vec2(400.0, 200.0), opendyv_platform::InputBackendKind::DryRun));
        let executor = dry_executor(app.session.overlay.clone());
        let private = "private-sample";
        for command in [
            json!({"type":"computer.ink","tool":"pen","points":[[123456789,456789123],[987654321,432109876]]}),
            json!({"type":"computer.ink","tool":"pen","points":[[-100,30],[30,-100]]}),
            json!({"type":"computer.ink","tool":"pen","points":[[-20,100],[420,100]]}),
            json!({"type":"computer.ink","tool":"text1","points":[[0.25,0.25]],"text":private,"drawing_id":private}),
        ] {
            let result = execute(&executor, command).await;
            assert!(result.ok);
            assert_eq!(result.output.as_deref(), Some("overlay_updated"));
        }
        let rejected = execute(&executor, json!({"type":"ink","tool":"text1","text":private})).await;
        assert!(!rejected.ok);
        assert!(!rejected.error.unwrap().contains(private));
        app.refresh_annotations();
        let shapes = render(&app.session.overlay);
        let [Shape::Path(crossing), Shape::Circle(_)] = shapes.as_slice() else {
            panic!("expected clipped stroke and label")
        };
        assert_eq!(crossing.points, [pos2(0.0, 120.0), pos2(220.0, 120.0)]);
        for _ in 0..2 {
            let mut output = ctx.run_ui(Default::default(), |ui| app.preview(ui));
            output.textures_delta.clear();
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == private)));
            assert_eq!(output.shapes.iter().filter(|s| matches!(s.shape, Shape::Path(_))).count(), 1);
        }
        assert_eq!(
            app.last_paint,
            Some((4, PaintCounts { in_bounds: 1, partial: 1, off_canvas: 2, ..Default::default() }))
        );
        let logs = logs();
        for expected in [
            "Received annotation",
            "command_kind=\"ink\"",
            "tool=Text1",
            "gesture=Stroke",
            "point_count=2",
            "coordinate_space=\"normalized\"",
            "coordinate_space=\"pixel\"",
            "coordinate_space=\"none\"",
            "Converted annotation",
            "outcome=Applied",
            "revision=4",
            "skip_reason=missing drawing points",
            "painted=2",
            "skipped=2",
            "in_bounds=1",
            "partial=1",
            "off_canvas=2",
        ] {
            assert!(logs.contains(expected), "missing {expected}");
        }
        assert_eq!(logs.matches("Painted annotations").count(), 1);
        for sensitive in [private, "123456789", "456789123", "987654321", "432109876", "computer.ink", "drawing_id"] {
            assert!(!logs.contains(sensitive));
        }
    }

    #[test]
    fn preview_skips_outlines_surrounding_the_canvas_but_keeps_their_fills() {
        let state = OverlayState::new();
        for command in [
            json!({"type":"rect","from":[-50,-50],"to":[450,250]}),
            json!({"type":"circle","center":[200,100],"radius":300}),
            json!({"type":"circle","center":[-40,-40],"radius":45}),
            json!({"type":"fill","from":[-50,-50],"to":[450,250]}),
            json!({"type":"circle","center":[200,100],"radius":300,"style":{"fill":"#fff"}}),
            json!({"type":"circle","center":[200,100],"radius":150}),
        ] {
            state.apply_command(&serde_json::from_value(command).unwrap());
        }
        let (counts, shapes) = render_with_counts(&state);
        assert_eq!(counts, PaintCounts { partial: 3, off_canvas: 3, ..Default::default() });
        let [Shape::Rect(rect), Shape::Circle(fill), Shape::Circle(outline)] = shapes.as_slice() else {
            panic!("expected two fills and one visible outline")
        };
        assert_ne!(rect.fill, Color32::TRANSPARENT);
        assert_eq!(fill.fill, Color32::WHITE);
        assert_eq!(outline.fill, Color32::TRANSPARENT);
    }

    #[tokio::test]
    async fn receipt_counts_the_points_used_by_each_drawing_kind() {
        let (_guard, logs) = crate::runner::tests::capture_logs();
        let executor = dry_executor(Arc::default());
        for (command, count, space) in [
            (json!({"type":"line","from":[1,1],"to":[80,50]}), 2, "pixel"),
            (json!({"type":"box","from":[0,0],"to":[1,1]}), 2, "normalized"),
            (json!({"type":"rect","origin":[10,20]}), 1, "pixel"),
            (json!({"type":"fill","x":20,"y":30}), 1, "pixel"),
            (json!({"type":"circle","center":[0.5,0.5]}), 1, "normalized"),
            (json!({"type":"label","at":[20,30],"text":"sample"}), 1, "pixel"),
        ] {
            let kind = command["type"].as_str().unwrap().to_owned();
            assert!(execute(&executor, command).await.ok);
            let logs = logs();
            let receipt = logs
                .lines()
                .find(|line| line.contains("Received annotation") && line.contains(&format!("command_kind=\"{kind}\"")))
                .unwrap();
            assert!(receipt.contains(&format!("point_count={count}")));
            assert!(receipt.contains(&format!("coordinate_space=\"{space}\"")));
        }
    }

    #[test]
    fn preserves_rectangle_units_before_converting_endpoints_to_size() {
        let state = OverlayState::new();
        for command in [
            json!({"type":"rect","from":{"x":1,"y":1},"to":{"x":2,"y":2}}),
            json!({"type":"box","from":{"x":2,"y":2},"to":{"x":1,"y":1}}),
            json!({"type":"rect","origin":{"x":0.5,"y":0.5}}),
            json!({"type":"fill","origin":{"x":0.5,"y":0.5},"size":[40,20]}),
        ] {
            state.apply_command(&serde_json::from_value(command).unwrap());
        }
        let shapes = render(&state);
        let [Shape::Rect(local), Shape::Rect(reversed), Shape::Rect(default_size), Shape::Rect(sized)] =
            shapes.as_slice()
        else {
            panic!("expected four rectangles")
        };
        assert_eq!(local.rect, Rect::from_min_max(pos2(10.5, 70.5), pos2(11.0, 71.0)));
        assert_eq!(reversed.rect, local.rect);
        assert_eq!(default_size.rect, Rect::from_min_size(pos2(110.0, 120.0), vec2(60.0, 30.0)));
        assert_eq!(sized.rect, Rect::from_min_size(pos2(110.0, 120.0), vec2(20.0, 10.0)));
    }

    #[test]
    fn preserves_the_supplied_label_axis() {
        let state = OverlayState::new();
        for command in [json!({"type":"label","x":200,"text":"X"}), json!({"type":"label","y":100,"text":"Y"})] {
            state.apply_command(&serde_json::from_value(command).unwrap());
        }
        let shapes = render(&state);
        let [Shape::Circle(x), Shape::Circle(y)] = shapes.as_slice() else { panic!("expected two labels") };
        assert_eq!(x.center, pos2(110.0, 90.0));
        assert_eq!(y.center, pos2(30.0, 120.0));
    }

    #[test]
    fn projects_wire_commands_in_order_and_clears_the_preview() {
        let state = OverlayState::new();
        for command in [
            json!({"type":"box","from":{"x":0.75,"y":0.5},"to":{"x":0.25,"y":0.25}}),
            json!({"type":"rect","origin":{"x":30,"y":40},"size":{"width":80,"height":50},
                   "style":{"fill":"#00ff0080","stroke":"#f00","width":6}}),
            json!({"type":"fill","x":20,"y":30,"size":[80,40],"style":{"color":"#00f"}}),
            json!({"type":"circle","center":{"x":0.5,"y":0.5},"radius":0.25,
                   "style":{"fill":"#fff","stroke":"#000","width":4}}),
            json!({"type":"line","from":{"x":1,"y":1},"to":{"x":80,"y":40}}),
            json!({"type":"polyline","points":[{"x":0,"y":0},{"x":0.5,"y":0.25},{"x":1,"y":1}],
                   "style":{"stroke":"#0f0","width":8}}),
            json!({"type":"ink","ink":{"tool":"pen","gesture":"stroke","points":[{"x":20,"y":40},{"x":50,"y":60}],
                   "color":"#f00","size":10},"style":{"color":"#fff","width":1}}),
            json!({"type":"label","at":{"x":0.25,"y":0.75},"text":"Example","style":{"color":"#fff"}}),
        ] {
            state.apply_command(&serde_json::from_value(command).unwrap());
        }
        let shapes = render(&state);
        assert_eq!(shapes, render(&state));
        let [
            Shape::Rect(outline),
            Shape::Rect(rect),
            Shape::Rect(fill),
            Shape::Circle(circle),
            Shape::Path(line),
            Shape::Path(path),
            Shape::Path(ink),
            Shape::Circle(label),
        ] = shapes.as_slice()
        else {
            panic!("unexpected shapes: {shapes:?}")
        };
        assert_eq!(outline.rect, Rect::from_min_max(pos2(60.0, 95.0), pos2(160.0, 120.0)));
        assert_eq!(outline.fill, Color32::TRANSPARENT);
        assert_eq!(rect.rect, Rect::from_min_size(pos2(25.0, 90.0), vec2(40.0, 25.0)));
        assert_eq!(rect.fill, Color32::from_rgba_unmultiplied(0, 255, 0, 128));
        assert_eq!(rect.stroke, Stroke::new(3.0, Color32::RED));
        assert_eq!(fill.rect, Rect::from_min_size(pos2(20.0, 85.0), vec2(40.0, 20.0)));
        assert_eq!(fill.fill, Color32::BLUE);
        assert_eq!(fill.stroke, Stroke::NONE);
        assert_eq!(circle.center, pos2(110.0, 120.0));
        assert_eq!(circle.radius, 25.0);
        assert_eq!(circle.fill, Color32::WHITE);
        assert_eq!(circle.stroke, Stroke::new(2.0, Color32::BLACK));
        assert_eq!(line.points, [pos2(10.5, 70.5), pos2(50.0, 90.0)]);
        assert_eq!(path.points, [pos2(10.0, 70.0), pos2(110.0, 95.0), pos2(210.0, 170.0)]);
        assert_eq!(path.stroke.color, ColorMode::Solid(Color32::GREEN));
        assert_eq!(path.stroke.width, 4.0);
        assert_eq!(ink.points, [pos2(20.0, 90.0), pos2(35.0, 100.0)]);
        assert_eq!(ink.stroke.color, ColorMode::Solid(Color32::RED));
        assert_eq!(ink.stroke.width, 5.0);
        assert_eq!(label.center, pos2(60.0, 145.0));
        assert_eq!(label.fill, Color32::WHITE);
        state.apply_command(&serde_json::from_value(json!({"type":"annotations.clear"})).unwrap());
        assert!(render(&state).is_empty());
    }

    #[test]
    fn rejects_malformed_geometry_and_paints_single_ink_points() {
        let state = OverlayState::new();
        for command in [
            json!({"type":"rect","size":[3]}),
            json!({"type":"fill","size":{"w":-3,"h":1}}),
            json!({"type":"circle","x":10,"y":10,"radius":1e100}),
            json!({"type":"polyline","points":[]}),
            json!({"type":"ink","ink":{"tool":"pen","gesture":"down","points":[{"x":100,"y":50}],
                   "color":"invalid","size":8}}),
        ] {
            state.apply_command(&serde_json::from_value(command).unwrap());
        }
        let shapes = render(&state);
        let [Shape::Circle(dot)] = shapes.as_slice() else { panic!("expected one dot") };
        assert_eq!(dot.center, pos2(60.0, 95.0));
        assert_eq!(dot.radius, 2.0);
        assert_eq!(dot.fill, Color32::from_rgb(56, 189, 248));
    }

    #[test]
    fn answers_wrap_without_colliding_at_the_same_anchor() {
        let (ctx, mut app) = launcher();
        let long = "Antwort mit Umlauten äöü ".repeat(55);
        for text in [&long[..], "23 + 19 = 42"] {
            let cmd = json!({"type":"ink","tool":"text1","points":[[1760,550]],"text":text});
            app.session.overlay.apply_command(&serde_json::from_value(cmd).unwrap());
        }
        app.refresh_annotations();
        assert!(app.answer_open && app.annotations);
        let render_answers = |app: &mut OpenDyvGui, compact| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420., 160.))),
                ..Default::default()
            };
            ctx.run_ui(raw, |ui| app.answers(ui, compact))
                .shapes
                .into_iter()
                .filter_map(|s| {
                    let Shape::Text(t) = s.shape else { return None };
                    (t.galley.text() == long || t.galley.text() == "23 + 19 = 42").then(|| t.visual_bounding_rect())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(render_answers(&mut app, true).len(), 1);
        let cards = render_answers(&mut app, false);
        assert_eq!(cards.len(), 2);
        assert!(cards[0].bottom() < cards[1].top());
        assert!(cards[1].right() <= 420. && cards[1].height() > 160.);
        app.answer_open = false;
        app.refresh_annotations();
        assert!(!app.answer_open);
        app.session.overlay.clear();
        app.refresh_annotations();
        assert!(app.drawables.is_empty() && !app.answer_open);
    }

    #[test]
    fn linux_preview_stays_interactive_without_transparency() {
        for server in [DisplayServer::X11, DisplayServer::Wayland] {
            let viewport = launcher_viewport(server);
            assert_ne!(viewport.mouse_passthrough, Some(true));
            assert_ne!(viewport.transparent, Some(true));
            assert_eq!(viewport.window_level == Some(egui::WindowLevel::AlwaysOnTop), server == DisplayServer::X11);
        }
    }
}
