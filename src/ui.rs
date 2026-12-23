//! 설정 창

use crate::{
    app::{Event, app},
    config::{Anchor, Config, MicChoice, Target, TriggerMode, Unit},
    mic, overlay, programs, sync, tray,
};
use eframe::egui::{self, Color32, DragValue, RichText};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

const MS_HINT: &str = "(1000ms = 1초)";

pub struct Ui {
    config: Config,
    unsaved: bool,
    message: Option<String>,
    icons: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// 다음에 클릭하는 프로그램을 추가하려고 기다리는 중
    picking: bool,
    /// 입력 중인 연결 코드
    code_draft: String,
    mics: Vec<MicChoice>,
    dialog: Option<mpsc::Receiver<Option<Vec<PathBuf>>>>,
}

fn install_korean_font(ctx: &egui::Context) {
    let windir = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    let Ok(bytes) = std::fs::read(Path::new(&windir).join(r"Fonts\malgun.ttf")) else { return };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("malgun".into(), Arc::new(egui::FontData::from_owned(bytes)));
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "malgun".into());
    fonts.families.entry(egui::FontFamily::Monospace).or_default().push("malgun".into());
    ctx.set_fonts(fonts);
}

impl Ui {
    pub fn new(cc: &eframe::CreationContext<'_>, message: Option<String>) -> Self {
        install_korean_font(&cc.egui_ctx);
        let _ = app().ui.set(cc.egui_ctx.clone());
        if let Ok(handle) = cc.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            tray::set_main_window(h.hwnd.get());
        }
        Self {
            config: app().config.read().unwrap().clone(),
            unsaved: false,
            message,
            icons: HashMap::new(),
            picking: false,
            code_draft: app().config.read().unwrap().sync.code.clone(),
            mics: mic::list(),
            dialog: None,
        }
    }

    fn icon(&mut self, ui: &mut egui::Ui, path: &Path) {
        let texture = self.icons.entry(path.to_owned()).or_insert_with(|| {
            let px = programs::load_icon(path)?;
            let image = egui::ColorImage::from_rgba_unmultiplied([programs::ICON_SIZE; 2], &px);
            Some(ui.ctx().load_texture(path.to_string_lossy(), image, egui::TextureOptions::LINEAR))
        });
        let size = egui::vec2(28.0, 28.0);
        match texture {
            Some(t) => ui.add(egui::Image::new((t.id(), size))),
            None => ui.add_sized(size, egui::Label::new("?")),
        };
    }

    fn add_target(&mut self, target: Target) {
        if self.config.targets.iter().any(|t| programs::same_name(&t.path, &target.path)) {
            self.message = Some(format!("같은 파일명의 프로그램이 이미 목록에 있습니다: {}", target.name));
        } else {
            self.message = None;
            self.config.targets.push(target);
        }
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("대상 프로그램 선택")
                .add_filter("프로그램", &["exe"])
                .pick_files();
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.dialog = Some(rx);
    }

    fn poll_dialog(&mut self) {
        let Some(rx) = &self.dialog else { return };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {}
            result => {
                self.dialog = None;
                for path in result.ok().flatten().unwrap_or_default() {
                    self.add_target(programs::target_from(path));
                }
            }
        }
    }

    fn status(&self, ui: &mut egui::Ui) {
        let status = app().status();
        ui.horizontal(|ui| {
            if status.muted {
                let text = if self.config.no_mic { "● 다른 PC의 마이크 꺼짐" } else { "● 마이크 꺼짐" };
                ui.label(RichText::new(text).color(Color32::from_rgb(220, 60, 60)).strong());
            } else if status.mic_idle {
                let reason = if self.config.no_mic { "연결된 PC 없음" } else { "사용 중인 마이크 없음" };
                ui.label(RichText::new(format!("○ 입력 감지됨: {reason}")).strong());
            } else if self.config.targets.is_empty() {
                ui.label(RichText::new("○ 대상 프로그램을 추가하세요").strong());
            } else {
                ui.label(RichText::new("● 감시 중").color(Color32::from_rgb(40, 160, 80)).strong());
            }
            ui.weak("창을 닫아도 트레이에서 계속 동작합니다.");
        });
        for text in [&status.hook_error, &status.mic_error, &self.message].into_iter().flatten() {
            ui.colored_label(ui.visuals().error_fg_color, text);
        }
    }

    fn targets(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let text = if self.picking { "취소 (추가할 프로그램 창을 클릭하세요)" } else { "클릭해서 추가" };
            if ui.button(text).on_hover_text("누른 뒤 처음 클릭하는 프로그램을 추가합니다.").clicked() {
                self.picking = !self.picking;
            }
            if ui.add_enabled(self.dialog.is_none(), egui::Button::new("파일 선택…")).clicked() {
                self.open_dialog(ui.ctx());
            }
        });
        if self.config.targets.is_empty() {
            ui.weak("등록된 프로그램이 없습니다.");
        }
        let mut remove = None;
        for i in 0..self.config.targets.len() {
            let Target { name, path } = self.config.targets[i].clone();
            ui.push_id(i, |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    self.icon(ui, &path);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("삭제").clicked() {
                            remove = Some(i);
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            name_and_path(ui, &name, &path);
                        });
                    });
                });
            });
        }
        if let Some(i) = remove {
            let removed = self.config.targets.remove(i);
            self.icons.remove(&removed.path);
            programs::forget_icon(&removed.path);
        }
    }

    /// 추가 버튼을 누른 뒤 처음으로 앞에 온 다른 프로그램을 추가한다.
    fn poll_pick(&mut self, ctx: &egui::Context) {
        if !self.picking {
            return;
        }
        if tray::is_minimized() {
            self.picking = false; // 최소화하면 엉뚱한 창이 앞으로 오므로 취소
        } else if let Some(exe) = programs::picked_by_user() {
            self.picking = false;
            self.add_target(programs::target_from(exe));
            tray::show_main();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn microphone(&mut self, ui: &mut egui::Ui) {
        const AUTO: &str = "자동 (사용 중인 마이크)";
        const NONE: &str = "마이크 없음 (다른 PC의 마이크만 음소거)";
        let cfg = &mut self.config;
        let current = match &cfg.mic {
            _ if cfg.no_mic => NONE.to_owned(),
            None => AUTO.to_owned(),
            Some(m) if self.mics.iter().any(|x| x.id == m.id) => m.name.clone(),
            Some(m) => format!("{} (연결 안 됨 → 자동)", m.name),
        };
        let response = egui::ComboBox::from_id_salt("mic").width(400.0).selected_text(current).show_ui(ui, |ui| {
            if ui.selectable_label(!cfg.no_mic && cfg.mic.is_none(), AUTO).clicked() {
                (cfg.no_mic, cfg.mic) = (false, None);
            }
            if ui.selectable_label(cfg.no_mic, NONE).clicked() {
                (cfg.no_mic, cfg.mic) = (true, None);
            }
            for m in &self.mics {
                if ui.selectable_label(cfg.mic.as_ref().is_some_and(|x| x.id == m.id), &m.name).clicked() {
                    (cfg.no_mic, cfg.mic) = (false, Some(m.clone()));
                }
            }
        });
        if cfg.no_mic && !cfg.sync.enabled {
            ui.colored_label(ui.visuals().warn_fg_color, "아래의 2PC 동기화를 켜야 다른 PC의 마이크를 음소거합니다.");
        }
        if response.response.clicked() {
            self.mics = mic::list();
        }
    }

    fn trigger(&mut self, ui: &mut egui::Ui) {
        let t = &mut self.config.trigger;
        ui.radio_value(&mut t.mode, TriggerMode::Immediate, "즉시: 첫 입력부터 음소거");
        ui.horizontal(|ui| {
            ui.radio_value(&mut t.mode, TriggerMode::Burst, "연속 입력:");
            ui.add_enabled_ui(t.mode == TriggerMode::Burst, |ui| {
                ui.add(DragValue::new(&mut t.burst_ms).range(100..=60_000).speed(10).suffix("ms"));
                ui.label("안에");
                ui.add(DragValue::new(&mut t.burst_count).range(2..=100).suffix("타"));
                ui.label("이상이면 음소거");
            });
            ui.weak(MS_HINT);
        });
    }

    fn overlay(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.config.overlay;
        let before = o.clone();
        ui.horizontal(|ui| {
            ui.checkbox(&mut o.enabled, "음소거 중일 때 화면에 표시");
            if ui.button("미리보기").clicked() {
                overlay::preview();
            }
        });
        ui.add_enabled_ui(o.enabled, |ui| {
            egui::Grid::new("overlay").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("모니터");
                let monitors = overlay::monitors();
                let label = |number: u32| match monitors.iter().find(|m| m.number == number) {
                    _ if number == 0 => "기본 모니터".to_owned(),
                    Some(m) => {
                        let primary = if m.primary { ", 기본" } else { "" };
                        format!("{number}번 ({}×{}{primary})", m.width, m.height)
                    }
                    None => format!("{number}번 (연결 안 됨 → 기본 모니터에 표시)"),
                };
                egui::ComboBox::from_id_salt("monitor").width(260.0).selected_text(label(o.monitor)).show_ui(
                    ui,
                    |ui| {
                        for n in std::iter::once(0).chain(monitors.iter().map(|m| m.number)) {
                            ui.selectable_value(&mut o.monitor, n, label(n));
                        }
                    },
                );
                ui.end_row();

                ui.label("기준 위치");
                egui::Grid::new("anchor").spacing([4.0, 4.0]).show(ui, |ui| {
                    use Anchor::*;
                    let rows = [
                        [Some((TopLeft, "좌상")), Some((Top, "상")), Some((TopRight, "우상"))],
                        [Some((Left, "좌")), None, Some((Right, "우"))],
                        [Some((BottomLeft, "좌하")), Some((Bottom, "하")), Some((BottomRight, "우하"))],
                    ];
                    for row in rows {
                        for cell in row {
                            match cell {
                                Some((anchor, text)) => {
                                    let button = egui::Button::selectable(o.anchor == anchor, text);
                                    if ui.add_sized([48.0, 24.0], button).clicked() {
                                        o.anchor = anchor;
                                    }
                                }
                                None => {
                                    ui.label("");
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
                ui.end_row();

                ui.label("간격");
                ui.horizontal(|ui| {
                    let (limit, suffix, speed) = match o.unit {
                        Unit::Pixel => (10_000.0, "px", 1.0),
                        Unit::Percent => (100.0, "%", 0.2),
                    };
                    for (name, value) in [("X", &mut o.x), ("Y", &mut o.y)] {
                        ui.label(name);
                        ui.add(
                            DragValue::new(value).range(-limit..=limit).speed(speed).max_decimals(1).suffix(suffix),
                        );
                    }
                    ui.selectable_value(&mut o.unit, Unit::Pixel, "px");
                    ui.selectable_value(&mut o.unit, Unit::Percent, "%");
                });
                ui.end_row();
            });
        });
        if *o != before && o.enabled {
            overlay::preview();
        }
    }

    fn sync(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.config.sync;
        if ui.checkbox(&mut s.enabled, "다른 PC에서 입력해도 함께 음소거").changed() && s.enabled && s.code.is_empty() {
            s.code = sync::new_code();
            self.code_draft = s.code.clone();
        }
        if !s.enabled {
            ui.weak("같은 공유기에 연결된 두 PC의 마이크를 함께 끄고 켭니다.");
            return;
        }
        ui.horizontal(|ui| {
            ui.label("연결 코드");
            let edit = egui::TextEdit::singleline(&mut self.code_draft).desired_width(190.0);
            if ui.add(edit).changed()
                && let Some(code) = sync::normalize_code(&self.code_draft)
            {
                s.code = code;
            }
            if ui.button("복사").clicked() {
                ui.ctx().copy_text(s.code.clone());
            }
            if ui.button("새 코드").on_hover_text("바꾸면 다른 PC에도 다시 입력해야 합니다.").clicked() {
                s.code = sync::new_code();
                self.code_draft = s.code.clone();
            }
        });
        if sync::normalize_code(&self.code_draft).is_none() {
            ui.colored_label(ui.visuals().warn_fg_color, "코드는 16글자입니다. 다른 PC에 표시된 코드를 그대로 입력하세요.");
            return;
        }
        let status = app().status();
        if let Some(e) = status.sync_error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        } else if status.sync_peers.is_empty() {
            ui.label("○ 다른 PC를 찾는 중… 이 코드를 다른 PC의 연결 코드 칸에 입력하세요.");
            ui.weak("계속 연결되지 않으면 두 PC의 Windows 방화벽에서 MuteMicOnKey를 허용하세요.");
        } else {
            let text = format!("● 연결됨: {}", status.sync_peers.join(", "));
            ui.label(RichText::new(text).color(Color32::from_rgb(40, 160, 80)).strong());
        }
    }

    /// 바뀐 설정을 즉시 적용하고, 드래그가 끝나면 저장한다.
    fn apply(&mut self, ctx: &egui::Context) {
        if *app().config.read().unwrap() != self.config {
            *app().config.write().unwrap() = self.config.clone();
            app().send(Event::ConfigChanged);
            overlay::refresh();
            self.unsaved = true;
        }
        if self.unsaved && !ctx.input(|i| i.pointer.any_down()) {
            self.save();
        }
    }

    fn save(&mut self) {
        self.unsaved = false;
        if let Err(e) = self.config.save() {
            self.message = Some(format!("설정 저장 실패: {e}"));
        }
    }
}

fn name_and_path(ui: &mut egui::Ui, name: &str, path: &Path) {
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
    let mut text = RichText::new(path.to_string_lossy()).small();
    if path.is_file() {
        text = text.weak();
    } else {
        text = RichText::new(format!("위치 변경됨(실행하면 갱신): {}", path.display())).small().color(ui.visuals().warn_fg_color);
    }
    ui.add(egui::Label::new(text).truncate());
}

fn section(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(16.0).strong());
        ui.add_space(4.0);
        content(ui);
    });
}

impl eframe::App for Ui {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // 작업 스레드가 갱신한 프로그램 경로를 가져와 저장한다.
        let shared = app().config.read().unwrap().clone();
        if shared != self.config {
            self.config = shared;
            self.save();
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.unsaved {
                self.save();
            }
            self.picking = false;
            tray::hide_main();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.poll_dialog();
        self.poll_pick(ui.ctx());
        egui::CentralPanel::default().show(ui, |ui| {
            self.status(ui);
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                section(ui, "대상 프로그램", |ui| self.targets(ui));
                section(ui, "마이크", |ui| self.microphone(ui));
                section(ui, "음소거 기준", |ui| self.trigger(ui));
                section(ui, "음소거 해제 기준", |ui| {
                    ui.horizontal(|ui| {
                        ui.add(DragValue::new(&mut self.config.release_ms).range(100..=3_600_000).speed(10).suffix("ms"));
                        ui.label("동안 입력이 없으면 해제");
                        ui.weak(MS_HINT);
                    });
                });
                section(ui, "오버레이", |ui| self.overlay(ui));
                section(ui, "2PC 동기화", |ui| self.sync(ui));
            });
        });
        self.apply(ui.ctx());
    }
}
