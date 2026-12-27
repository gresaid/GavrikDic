use crate::*;
use eframe::egui::{self, Color32, RichText};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

const LIGHT_INK: Color32 = Color32::from_rgb(0x1a, 0x1c, 0x1f);
const ACCENT: Color32 = Color32::from_rgb(0x3a, 0x83, 0xf7);

fn theme_visuals(theme: egui::Theme) -> egui::Visuals {
    let mut visuals = match theme {
        egui::Theme::Light => {
            let mut light = egui::Visuals::light();
            light.panel_fill = Color32::WHITE;
            light.window_stroke.color = Color32::from_gray(226);
            light.weak_text_color = Some(Color32::from_gray(98));
            light.hyperlink_color = Color32::from_rgb(27, 91, 181);
            light.error_fg_color = Color32::from_rgb(0xba, 0x26, 0x23);
            light.selection.bg_fill = Color32::from_rgb(224, 237, 255);
            light.selection.stroke.color = LIGHT_INK;
            light.widgets.inactive.weak_bg_fill = Color32::from_gray(246);
            light.widgets.hovered.weak_bg_fill = Color32::from_gray(237);
            light
        }
        egui::Theme::Dark => {
            let mut dark = egui::Visuals::dark();
            dark.panel_fill = Color32::from_gray(0x18);
            dark.window_stroke.color = Color32::from_gray(48);
            dark.weak_text_color = Some(Color32::from_gray(170));
            dark.hyperlink_color = Color32::from_rgb(125, 175, 255);
            dark.error_fg_color = Color32::from_rgb(0xfa, 0x42, 0x3e);
            dark.extreme_bg_color = Color32::from_gray(19);
            dark.selection.bg_fill = Color32::from_rgb(32, 58, 98);
            dark.selection.stroke.color = Color32::WHITE;
            dark.widgets.inactive.weak_bg_fill = Color32::from_gray(37);
            dark.widgets.hovered.weak_bg_fill = Color32::from_gray(48);
            dark
        }
    };
    visuals.window_fill = visuals.panel_fill;
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.menu_corner_radius = egui::CornerRadius::same(10);
    visuals.text_cursor.stroke.color = ACCENT;

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke = visuals.window_stroke;
    widgets.active.weak_bg_fill = visuals.selection.bg_fill;
    widgets.active.bg_stroke.color = ACCENT;
    widgets.open.weak_bg_fill = widgets.hovered.weak_bg_fill;
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.fg_stroke.color = visuals.selection.stroke.color;
        widget.corner_radius = egui::CornerRadius::same(8);
    }
    visuals
}

pub struct App {
    updates: updates::Updates,
    #[cfg(all(windows, feature = "dynamic-backends"))]
    cuda_transfer: Option<Arc<accelerator::Transfer>>,
    logo: egui::TextureHandle,
    devices: Option<Vec<(String, String)>>,
    #[cfg(all(windows, feature = "dynamic-backends"))]
    cuda_install: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    #[cfg(all(windows, feature = "dynamic-backends"))]
    cuda_notice: String,
    backend: Backend,
    pending: Vec<PathBuf>,
    confirm: Option<usize>,
    previous: Option<(u64, i64)>,
    page: usize,
    selected: Option<i64>,
    version: usize,
    show_timestamps: bool,
    download: Option<(usize, Arc<AtomicBool>, Arc<AtomicU64>)>,
    notice: String,
    transfer_start: Option<(std::time::Instant, u64)>,
    install_result: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}
impl App {
    pub fn new(backend: Backend, ctx: &egui::Context) -> Self {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_visuals_of(theme, theme_visuals(theme));
        }
        let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/GavrikDic-64.png"))
            .expect("embedded logo");
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.rgba,
        );
        Self {
            updates: Default::default(),
            #[cfg(all(windows, feature = "dynamic-backends"))]
            cuda_transfer: None,
            logo: ctx.load_texture("GavrikDic", image, egui::TextureOptions::LINEAR),
            devices: None,
            #[cfg(all(windows, feature = "dynamic-backends"))]
            cuda_install: None,
            #[cfg(all(windows, feature = "dynamic-backends"))]
            cuda_notice: String::new(),
            backend,
            pending: vec![],
            confirm: None,
            previous: None,
            page: 0,
            selected: None,
            version: 0,
            show_timestamps: false,
            download: None,
            notice: String::new(),
            transfer_start: None,
            install_result: None,
        }
    }
    fn install(&mut self, index: usize, source: Option<std::path::PathBuf>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicU64::new(0));
        let c = cancel.clone();
        let p = progress.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.notice.clear();
        let base = if source.is_some() {
            0
        } else {
            downloaded_bytes(&models::MODELS[index])
        };
        self.transfer_start = Some((std::time::Instant::now(), base));
        std::thread::spawn(move || {
            let result = models::install(index, &model_dir(), source.as_deref(), &c, |n| {
                p.store(n, Ordering::Relaxed)
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
        self.download = Some((index, cancel, progress));
        self.install_result = Some(rx);
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}
impl App {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if let Some(result) = self
            .install_result
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.notice = match result {
                Ok(()) => "Модель установлена".to_owned(),
                Err(e) => {
                    crate::diagnostic("INSTALL_FAILED");
                    format!("Не удалось установить модель: {e}")
                }
            };
            self.download = None;
            self.install_result = None;
        }
        let state = self.backend.snapshot();
        let mut settings = state.settings.clone();
        self.updates.poll(&ctx, settings.check_updates);
        match settings.theme.as_str() {
            "Светлая" => ctx.set_theme(egui::ThemePreference::Light),
            "Тёмная" => ctx.set_theme(egui::ThemePreference::Dark),
            _ => ctx.set_theme(egui::ThemePreference::System),
        }
        ui.set_style(ctx.global_style());
        if !ctx.egui_wants_keyboard_input() {
            use egui::Key;
            let key = |k| ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, k));
            for (page, k) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]
                .into_iter()
                .enumerate()
            {
                if key(k) {
                    self.page = page;
                    self.selected = None;
                }
            }
            if key(Key::O) {
                if let Some(paths) = rfd::FileDialog::new().pick_files() {
                    self.accept(paths, &settings);
                }
            } else if key(Key::Enter) {
                match self.page {
                    0 if !self.pending.is_empty()
                        && model_dir()
                            .join(models::MODELS[settings.model].file)
                            .is_file() =>
                    {
                        self.start(&settings)
                    }
                    1 if state.jobs.iter().any(|j| j.status == "Обработка") => {
                        self.backend.send(Cmd::PauseAll)
                    }
                    1 => self.backend.send(Cmd::Start),
                    _ => {}
                }
            } else if self.selected.is_some()
                && !ctx.any_popup_open()
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                self.selected = None;
            }
        }
        let dropped: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|path| !path.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            self.accept(dropped, &settings);
        }
        egui::Panel::left("navigation")
            .resizable(false)
            .default_size(205.0)
            .show(ui, |ui| {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), egui::Vec2::splat(28.)));
                    ui.heading("GavrikDic");
                    ui.weak(env!("CARGO_PKG_VERSION"));
                });

                ui.add_space(22.0);
                for (index, title) in [
                    "Новая транскрибация",
                    "Очередь",
                    "История",
                    "Модели",
                    "Настройки",
                ]
                .iter()
                .enumerate()
                {
                    let text = if index == 1 {
                        format!(
                            "{}  {}",
                            title,
                            state.jobs.iter().filter(|j| j.status != "Готово").count()
                        )
                    } else {
                        title.to_string()
                    };
                    if navigation(ui, index, &text, self.page == index)
                        .on_hover_text(format!("{}+{}", MOD_KEY, index + 1))
                        .clicked()
                    {
                        self.page = index;
                        self.selected = None;
                    }
                    ui.add_space(5.0);
                }
                if ctx.content_rect().width() > 800.0 && ui.available_height() > 185. {
                    ui.add_space(24.0);
                    ui.label(RichText::new("НЕДАВНИЕ ЗАПИСИ").small().weak());
                    for job in state
                        .jobs
                        .iter()
                        .rev()
                        .filter(|j| !j.versions.is_empty())
                        .take(5)
                    {
                        let name = job.path.file_name().unwrap_or_default().to_string_lossy();
                        if ui
                            .add(egui::Button::new(name.as_ref()).truncate())
                            .on_hover_text(job.path.display().to_string())
                            .clicked()
                        {
                            self.selected = Some(job.id);
                            self.page = 2;
                            self.open_result(job, settings.timestamps);
                        }
                    }
                }
            });
        if self.previous != state.completed {
            self.previous = state.completed;
            if self.page == 1 {
                if let Some((_, id)) = state.completed {
                    if let Some(j) = state
                        .jobs
                        .iter()
                        .find(|j| j.id == id && !j.versions.is_empty())
                    {
                        self.open_result(j, settings.timestamps);
                    }
                }
            }
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(9., 8.);
            self.updates.banner(ui);
            if !state.message.is_empty() {
                ui.label(&state.message);
            }
            egui::ScrollArea::vertical()
                .id_salt((self.page, self.selected))
                .show(ui, |ui| {
                    ui.add_space(14.);
                    if let Some(j) = state
                        .jobs
                        .iter()
                        .find(|j| Some(j.id) == self.selected && !j.versions.is_empty())
                    {
                        self.result(ui, j, &mut settings);
                    } else {
                        match self.page {
                            0 => self.new_page(ui, &mut settings),
                            1 => self.queue(ui, &state),
                            2 => self.history(ui, &state),
                            3 => self.models_page(ui, &state, &mut settings),
                            _ => self.settings_page(ui, &mut settings),
                        }
                    }
                });
        });
        // Settings are only persisted when changed by a control.
        if settings != state.settings {
            self.backend.send(Cmd::Settings(settings));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(
            if self.download.is_some() || state.jobs.iter().any(|j| j.status == "Обработка")
            {
                250
            } else {
                1000
            },
        ));
    }
}
fn timestamp_combo(
    ui: &mut egui::Ui,
    format: &mut TimestampFormat,
    transcript: Option<&Transcript>,
) {
    use TimestampFormat::*;
    let choices = [
        (Start, "Начало фразы"),
        (Range, "Начало и конец"),
        (Every30, "Каждые 30 секунд"),
        (Every60, "Каждую минуту"),
    ];
    let available = |f: TimestampFormat| transcript.is_none_or(|t| f.supported(t));
    let mut current = if available(*format) { *format } else { Start };
    let label = choices.iter().find(|(f, _)| *f == current).unwrap().1;
    egui::ComboBox::from_label("Формат TXT")
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (choice, label) in choices {
                if available(choice) && ui.selectable_value(&mut current, choice, label).clicked() {
                    *format = choice;
                }
            }
        });
}
// Catalog indices are persisted in the queue and settings.
const RECOMMENDED: [usize; 2] = [0, 3];
fn model_order() -> impl Iterator<Item = usize> {
    RECOMMENDED
        .into_iter()
        .chain((0..models::MODELS.len()).filter(|i| !RECOMMENDED.contains(i)))
}
fn model_combo(ui: &mut egui::Ui, model: &mut usize) {
    *model = (*model).min(models::MODELS.len() - 1);
    egui::ComboBox::from_label("Модель")
        .selected_text(models::MODELS[*model].name)
        .show_ui(ui, |ui| {
            for i in model_order() {
                let m = &models::MODELS[i];
                ui.selectable_value(model, i, m.name);
            }
        });
}
fn language_combo(ui: &mut egui::Ui, language: &mut String, model: usize) {
    let base = [
        ("auto", "Автоматически"),
        ("ru", "Русский"),
        ("en", "Английский"),
    ];
    let other = [
        ("de", "Немецкий"),
        ("fr", "Французский"),
        ("es", "Испанский"),
        ("it", "Итальянский"),
        ("pl", "Польский"),
        ("uk", "Украинский"),
        ("nl", "Нидерландский"),
        ("pt", "Португальский"),
        ("fi", "Финский"),
        ("sv", "Шведский"),
    ];
    if model == 3 && !base.iter().any(|(k, _)| *k == language.as_str()) {
        *language = "auto".into();
    }
    let title = base
        .iter()
        .chain(other.iter())
        .find(|(k, _)| *k == language.as_str())
        .map_or("Автоматически", |(_, v)| *v);
    egui::ComboBox::from_label("Язык")
        .selected_text(title)
        .show_ui(ui, |ui| {
            for (k, v) in base {
                ui.selectable_value(language, k.into(), v);
            }
            if model != 3 {
                ui.separator();
                ui.weak("Другие языки");
                for (k, v) in other {
                    ui.selectable_value(language, k.into(), v);
                }
            }
        });
}
impl App {
    fn open_result(&mut self, j: &Job, times: bool) {
        self.page = 2;
        self.selected = Some(j.id);
        self.version = j.versions.len().saturating_sub(1);
        self.show_timestamps = times;
    }
    fn accept(&mut self, paths: Vec<PathBuf>, s: &Settings) {
        self.pending.extend(paths);
        if s.auto_start {
            self.start(s);
        } else {
            self.page = 0;
            self.selected = None;
        }
    }
    fn start(&mut self, s: &Settings) {
        self.backend.send(Cmd::Settings(s.clone()));
        self.backend
            .send(Cmd::Add(std::mem::take(&mut self.pending)));
        self.backend.send(Cmd::Start);
        self.page = 1;
        self.selected = None;
    }
    fn new_page(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        title(ui, "Новая транскрибация", "");
        egui::Frame::group(ui.style())
            .inner_margin(24.0)
            .corner_radius(12.0)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.heading("Перетащите файлы или папку");
                    ui.add_space(10.);
                    if ui.button("Выбрать файлы").clicked() {
                        if let Some(paths) = rfd::FileDialog::new().pick_files() {
                            self.accept(paths, s);
                        }
                    }
                    if ui.button("Выбрать папку").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.accept(vec![p], s);
                        }
                    }
                });
            });
        if !self.pending.is_empty() {
            ui.add_space(8.);
            egui::ScrollArea::vertical()
                .id_salt("pending")
                .max_height(105.)
                .show(ui, |ui| {
                    self.pending.retain(|p| {
                        ui.horizontal(|ui| {
                            let keep = !ui.small_button("Убрать").clicked();
                            ui.label(p.file_name().unwrap_or_default().to_string_lossy())
                                .on_hover_text(p.display().to_string());
                            keep
                        })
                        .inner
                    });
                });
        }
        ui.add_space(20.);
        model_combo(ui, &mut s.model);
        language_combo(ui, &mut s.language, s.model);
        ui.checkbox(&mut s.auto_export, "Автоматически экспортировать результат");
        ui.checkbox(&mut s.timestamps, "Тайм-коды при наличии");
        if s.timestamps {
            timestamp_combo(ui, &mut s.timestamp_format, None);
        }
        ui.add_space(14.);
        if !model_dir().join(models::MODELS[s.model].file).is_file() {
            ui.label("Выбранная модель ещё не установлена.");
            if primary(ui, "Перейти к моделям", true) {
                self.page = 3;
            }
        } else if primary(ui, "Начать", !self.pending.is_empty()) {
            self.start(s);
        }
    }
    fn queue(&self, ui: &mut egui::Ui, state: &State) {
        title(ui, "Очередь", "Файлы обрабатываются по одному.");
        ui.weak(crate::engine::device_status());
        let jobs: Vec<_> = state
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.status != "Готово")
            .collect();
        if jobs.is_empty() {
            ui.label("Очередь пуста. Добавьте файлы на главном экране.");
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if primary(
                ui,
                "Запустить очередь",
                jobs.iter().any(|(_, j)| j.status == "Ожидание")
                    && !jobs.iter().any(|(_, j)| j.status == "Обработка"),
            ) {
                self.backend.send(Cmd::Start);
            }
            if ui
                .add_enabled(
                    jobs.iter().any(|(_, j)| j.status == "Обработка"),
                    egui::Button::new("Пауза всей очереди"),
                )
                .clicked()
            {
                self.backend.send(Cmd::PauseAll);
            }
        });
        for (position, &(index, j)) in jobs.iter().enumerate() {
            ui.add_space(10.);
            ui.push_id(j.id, |ui| {
                card(ui, |ui| {
                    ui.strong(j.path.file_name().unwrap_or_default().to_string_lossy())
                        .on_hover_text(j.path.display().to_string())
                        .context_menu(|ui| file_actions(ui, j));
                    ui.weak(format!("{} · {}", models::MODELS[j.model].name, j.status));
                    if !j.detail.is_empty() {
                        ui.label(&j.detail);
                    }
                    if j.status == "Обработка" || j.progress > 0. {
                        ui.add(egui::ProgressBar::new(j.progress).show_percentage());
                    }
                    if matches!(j.status.as_str(), "Ожидание" | "Пауза") && j.progress == 0.
                    {
                        let (mut m, mut l) = (j.model, j.language.clone());
                        model_combo(ui, &mut m);
                        language_combo(ui, &mut l, m);
                        if m != j.model || l != j.language {
                            self.backend.send(Cmd::Configure(j.id, m, l));
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        let cmd = |ui: &mut egui::Ui, label: &str, c: Cmd| {
                            if ui.button(label).clicked() {
                                self.backend.send(c)
                            }
                        };
                        match j.status.as_str() {
                            "Ожидание" | "Обработка" => {
                                cmd(ui, "Пауза", Cmd::Pause(j.id))
                            }
                            "Пауза" => cmd(ui, "Продолжить", Cmd::Resume(j.id)),
                            "Ошибка" | "Отменено" => {
                                cmd(ui, "Повторить", Cmd::Retry(j.id, j.model))
                            }
                            _ => {}
                        }
                        if matches!(j.status.as_str(), "Ожидание" | "Пауза" | "Обработка")
                        {
                            cmd(ui, "Отменить", Cmd::Cancel(j.id));
                        }
                        if position > 0 {
                            cmd(
                                ui,
                                "Выше",
                                Cmd::Move(j.id, jobs[position - 1].0 as i32 - index as i32),
                            );
                        }
                        if let Some((next, _)) = jobs.get(position + 1) {
                            cmd(ui, "Ниже", Cmd::Move(j.id, *next as i32 - index as i32));
                        }
                        cmd(ui, "Убрать", Cmd::Remove(j.id));
                    });
                })
            });
        }
    }
    fn history(&mut self, ui: &mut egui::Ui, state: &State) {
        title(ui, "История", "Готовые записи и версии распознавания");
        if state.jobs.iter().all(|j| j.versions.is_empty()) {
            ui.label("Пока нет готовых записей.");
        }
        for j in state.jobs.iter().rev().filter(|j| !j.versions.is_empty()) {
            card(ui, |ui| {
                ui.strong(j.path.file_name().unwrap_or_default().to_string_lossy())
                    .on_hover_text(j.path.display().to_string())
                    .context_menu(|ui| file_actions(ui, j));
                ui.weak(format!("Версий — {}", j.versions.len()));
                if !j.path.exists() {
                    ui.label("Исходный файл недоступен");
                }
                if ui.button("Открыть").clicked() {
                    self.open_result(j, state.settings.timestamps);
                }
            });
            ui.add_space(8.);
        }
    }
    fn result(&mut self, ui: &mut egui::Ui, j: &Job, s: &mut Settings) {
        if ui.button("К истории").clicked() {
            self.selected = None;
        }
        ui.heading(j.path.file_name().unwrap_or_default().to_string_lossy());
        self.version = self.version.min(j.versions.len() - 1);
        let label = |i: usize| {
            format!(
                "{} · версия {}",
                models::MODELS[j.versions[i].model].name,
                i + 1
            )
        };
        egui::ComboBox::from_label("Версия")
            .selected_text(label(self.version))
            .show_ui(ui, |ui| {
                for i in (0..j.versions.len()).rev() {
                    ui.selectable_value(&mut self.version, i, label(i));
                }
            });
        let t = &j.versions[self.version];
        if t.text.trim().is_empty() {
            ui.label("Речь не распознана. Если на записи слышен голос, попробуйте отключить VAD в настройках и повторить обработку.");
        }
        if !t.segments.is_empty() {
            ui.checkbox(&mut self.show_timestamps, "Показывать тайм-коды");
        }
        let times = self.show_timestamps && !t.segments.is_empty();
        let timed;
        let displayed = if times {
            timestamp_combo(ui, &mut s.timestamp_format, Some(t));
            timed = t.timed_text(s.timestamp_format);
            timed.as_str()
        } else {
            t.text.as_str()
        };
        ui.horizontal_wrapped(|ui| {
            if ui.button("Копировать").clicked() {
                ui.ctx().copy_text(displayed.to_owned());
            }
            for (ext, json) in [("txt", false), ("json", true)] {
                if ui
                    .button(format!("Скачать {}", ext.to_uppercase()))
                    .clicked()
                {
                    let mut name = j
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    if s.add_model {
                        name.push_str(&format!(" - {}", models::MODELS[t.model].name));
                    }
                    let mut dialog = rfd::FileDialog::new().set_file_name(format!("{name}.{ext}"));
                    if let Some(dir) = &s.output {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(path) = dialog.save_file() {
                        self.backend
                            .send(Cmd::Export(j.id, self.version, path, json, times));
                    }
                }
            }
        });
        ui.add_space(10.);
        egui::ScrollArea::vertical()
            .id_salt((j.id, self.version))
            .max_height(320.)
            .show(ui, |ui| {
                let mut text = displayed;
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_width(f32::INFINITY)
                        .desired_rows(12),
                );
            });
        ui.add_space(12.);
        model_combo(ui, &mut s.model);
        if ui
            .add_enabled(
                j.path.is_file() && j.status != "Обработка",
                egui::Button::new("Распознать заново"),
            )
            .clicked()
        {
            self.backend.send(Cmd::Retry(j.id, s.model));
            self.page = 1;
            self.selected = None;
        }
    }
    fn models_page(&mut self, ui: &mut egui::Ui, state: &State, s: &mut Settings) {
        title(
            ui,
            "Модели",
            "Установленные модели работают без подключения к сети.",
        );
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        for i in model_order() {
            let m = &models::MODELS[i];
            let path = model_dir().join(m.file);
            let installed = path.is_file();
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(m.name);
                    if RECOMMENDED.contains(&i) {
                        let accent = if ui.visuals().dark_mode {
                            Color32::from_rgb(102, 222, 192)
                        } else {
                            Color32::from_rgb(0, 103, 83)
                        };
                        egui::Frame::new()
                            .fill(accent.gamma_multiply(0.12))
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(7, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new("Рекомендуем").small().color(accent));
                            });
                    }
                });
                ui.weak(format!(
                    "{} МБ · Q8_0 · {}",
                    m.bytes / 1_000_000,
                    if installed {
                        "Установлена"
                    } else {
                        "Не установлена"
                    }
                ));
                ui.label(
                    [
                        "Многоязычная модель для повседневной работы",
                        "Компактная версия Whisper",
                        "Многоязычная версия Whisper для подробных расшифровок",
                        "Русская и английская речь",
                    ][i],
                );
                if let Some((_, cancel, p)) = self.download.as_ref().filter(|(idx, _, _)| *idx == i)
                {
                    let bytes = p.load(Ordering::Relaxed);
                    if self
                        .transfer_start
                        .is_some_and(|(_, baseline)| bytes > 0 && bytes < baseline)
                    {
                        self.transfer_start = None;
                    }
                    let (start, base) = *self
                        .transfer_start
                        .get_or_insert((std::time::Instant::now(), bytes));
                    let secs = start.elapsed().as_secs_f64();
                    if bytes == m.bytes {
                        ui.weak("Проверяем SHA-256…");
                    } else if secs > 0.5 && bytes > base {
                        let speed = (bytes - base) as f64 / secs;
                        ui.weak(format!(
                            "{:.1} МБ/с · Осталось ≈ {}",
                            speed / 1e6,
                            download_eta(m.bytes.saturating_sub(bytes), speed)
                        ));
                    }
                    ui.add(
                        egui::ProgressBar::new(bytes as f32 / m.bytes as f32).text(format!(
                            "{} из {} МБ",
                            bytes / 1_000_000,
                            m.bytes / 1_000_000
                        )),
                    );
                    if ui
                        .add_enabled(
                            !cancel.load(Ordering::Relaxed),
                            egui::Button::new("Отменить"),
                        )
                        .clicked()
                    {
                        cancel.store(true, Ordering::Relaxed);
                    }
                } else if installed {
                    let busy = state.jobs.iter().any(|j| {
                        j.model == i
                            && matches!(j.status.as_str(), "Обработка" | "Ожидание" | "Пауза")
                    });
                    ui.horizontal_wrapped(|ui| {
                        if s.model == i {
                            ui.strong("По умолчанию");
                        } else if ui.button("Выбрать по умолчанию").clicked() {
                            s.model = i;
                        }
                        if ui
                            .add_enabled(!busy, egui::Button::new("Удалить"))
                            .on_disabled_hover_text("Модель используется в очереди")
                            .clicked()
                        {
                            self.confirm = Some(i);
                        }
                    });
                    if !busy && self.confirm == Some(i) {
                        ui.label(format!(
                            "Удалить файл модели {}? История сохранится.",
                            m.name
                        ));
                        ui.horizontal(|ui| {
                            if ui.button("Да, удалить").clicked() {
                                if !crate::engine::evict(i) {
                                    self.notice =
                                        "Модель занята. Дождитесь завершения обработки.".into();
                                    self.confirm = None;
                                    return;
                                }
                                self.notice = match std::fs::remove_file(&path) {
                                    Ok(()) => "Модель удалена".into(),
                                    Err(e) => format!("Ошибка удаления — {e}"),
                                };
                                self.confirm = None;
                            }
                            if ui.button("Оставить").clicked() {
                                self.confirm = None;
                            }
                        });
                    }
                } else {
                    let saved = downloaded_bytes(m);
                    let action = if saved > 0 {
                        ui.weak(format!(
                            "Сохранено {:.1} из {:.1} МБ",
                            saved as f64 / 1e6,
                            m.bytes as f64 / 1e6
                        ));
                        "Продолжить загрузку"
                    } else {
                        "Скачать"
                    };
                    ui.add_enabled_ui(self.download.is_none(), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if primary(ui, action, true) {
                                self.install(i, None);
                            }
                            if ui.button("Импортировать файл").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("GGUF", &["gguf"])
                                    .pick_file()
                                {
                                    self.install(i, Some(p));
                                }
                            }
                        })
                    });
                }
            });
            ui.add_space(10.);
        }
    }
    #[cfg(all(windows, feature = "dynamic-backends"))]
    fn cuda_settings(&mut self, ui: &mut egui::Ui) {
        use std::sync::mpsc::{TryRecvError, channel};
        if let Some(rx) = &self.cuda_install {
            self.cuda_notice = match rx.try_recv() {
                Ok(Ok(())) => {
                    "CUDA установлена. Перезапустите GavrikDic для подключения ускорения.".into()
                }
                Ok(Err(message)) => format!("Не удалось установить CUDA. {message}"),
                Err(TryRecvError::Disconnected) => "Установка CUDA прервана.".into(),
                Err(TryRecvError::Empty) => {
                    if let Some(t) = &self.cuda_transfer {
                        let n = t.received.load(Ordering::Relaxed);
                        if n < accelerator::ARCHIVE_SIZE {
                            ui.add(
                                egui::ProgressBar::new(n as f32 / accelerator::ARCHIVE_SIZE as f32)
                                    .text(format!("{:.1} / 482,5 МБ", n as f64 / 1e6)),
                            );
                            if ui.button("Отменить загрузку").clicked() {
                                t.cancel.store(true, Ordering::Relaxed);
                            }
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(200));
                            return;
                        }
                    }
                    ui.label("Устанавливаем CUDA…");
                    return;
                }
            };
            self.cuda_install = None;
            self.cuda_transfer = None;
        }
        if !self.cuda_notice.is_empty() {
            ui.label(&self.cuda_notice);
        }
        if crate::devices::choices()
            .iter()
            .any(|(key, _)| key.starts_with("cuda:"))
        {
            ui.weak("CUDA подключена. Для работы без ускорения выберите CPU.");
            return;
        }
        if root().join("Data/Runtime/CUDA").exists() {
            ui.weak("Пакет CUDA установлен. Если после перезапуска видеокарта не появилась, проверьте драйвер и совместимость пакета.");
            return;
        }
        let Some(package_bytes) = crate::accelerator::package_bytes() else {
            ui.weak("Для этой сборки пакет CUDA недоступен.");
            return;
        };
        ui.label(format!("Пакет CUDA · {:.1} МБ", package_bytes as f64 / 1e6));
        let local = root().with_file_name("GavrikDic-CUDA");
        let bundled = local.join("ggml-cuda.dll").is_file();
        ui.weak(
            "Дополнительный пакет для NVIDIA RTX 40. После установки перезапустите приложение.",
        );
        let online = ui.button("Скачать CUDA с GitHub · 482,5 МБ").clicked();
        let path = if bundled && ui.button("Установить CUDA из соседней папки").clicked()
        {
            Some(local)
        } else if ui.button("Выбрать папку пакета CUDA").clicked() {
            rfd::FileDialog::new()
                .set_title("Папка с пакетом CUDA")
                .pick_folder()
        } else {
            None
        };
        if online || path.is_some() {
            let transfer = Arc::new(accelerator::Transfer::default());
            self.cuda_transfer = online.then(|| transfer.clone());
            let (tx, rx) = channel();
            self.cuda_notice.clear();
            self.cuda_install = Some(rx);
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let result = match path {
                    Some(p) => accelerator::install(&p),
                    None => accelerator::download(&transfer),
                }
                .map_err(|e| format!("{e:#}"));
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
    }
    fn settings_page(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        title(ui, "Настройки", "");
        card(ui, |ui| self.updates.settings(ui, &mut s.check_updates));
        ui.add_space(10.);
        ui.collapsing("Горячие клавиши", |ui| {
            ui.label(format!("{MOD_KEY}+O     Выбрать файлы"));
            ui.label(format!("{MOD_KEY}+1 … 5     Перейти в раздел"));
            ui.label(format!(
                "{MOD_KEY}+Enter     Начать обработку или запустить / приостановить очередь"
            ));
            ui.label("Esc     Вернуться из результата в историю");
        });
        ui.add_space(8.);
        card(ui, |ui| {
            ui.strong("Интерфейс и распознавание");
            egui::ComboBox::from_label("Тема")
                .selected_text(&s.theme)
                .show_ui(ui, |ui| {
                    for theme in ["Системная", "Светлая", "Тёмная"] {
                        ui.selectable_value(&mut s.theme, theme.into(), theme);
                    }
                });
            model_combo(ui, &mut s.model);
            language_combo(ui, &mut s.language, s.model);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut s.completion_sound,
                    "Короткий звук по завершении очереди",
                );
                if ui.small_button("Прослушать").clicked() {
                    crate::sound::play();
                }
            });
            ui.checkbox(&mut s.auto_start, "Начинать сразу при добавлении файлов");
            ui.checkbox(
                &mut s.vad,
                "Определять речь и пропускать тишину (Silero VAD)",
            );
            ui.weak("Настройка применяется к новым запускам. При продолжении сохраняется прежний режим VAD.");
        });
        ui.add_space(14.);
        card(ui, |ui| {
            ui.strong("Ускорение");
            let devices = self.devices.get_or_insert_with(crate::devices::choices);
            let current = devices
                .iter()
                .find(|(key, _)| key == &s.device)
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| format!("Устройство недоступно ({})", s.device));
            egui::ComboBox::from_label("Устройство обработки")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (key, label) in devices.iter() {
                        ui.selectable_value(&mut s.device, key.clone(), label.as_str());
                    }
                });
            ui.label(crate::engine::device_status());
            #[cfg(all(windows, feature = "dynamic-backends"))]
            self.cuda_settings(ui);
        });
        ui.add_space(14.);
        card(ui, |ui| {
            ui.strong("Память");
            if let Some(index) = engine::resident() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("В памяти — {}", models::MODELS[index].name));
                    if ui.button("Выгрузить сейчас").clicked() {
                        engine::evict(index);
                    }
                });
            }
            let label = |minutes| match minutes {
                0 => "После каждого файла".to_owned(),
                u32::MAX => "При выходе".to_owned(),
                n => format!("Через {n} мин бездействия"),
            };
            egui::ComboBox::from_label("Выгружать модель")
                .selected_text(label(s.unload_minutes))
                .show_ui(ui, |ui| {
                    for minutes in [0, 5, 15, 30, u32::MAX] {
                        ui.selectable_value(&mut s.unload_minutes, minutes, label(minutes));
                    }
                });
            ui.weak("Пока модель в памяти, следующие файлы обрабатываются без повторной загрузки. При смене модели память освобождается.");
        });
        ui.add_space(14.);
        card(ui, |ui| {
            ui.strong("Экспорт");
            ui.checkbox(&mut s.auto_export, "Сохранять результат автоматически");
            ui.horizontal(|ui| {
                ui.label("Формат");
                ui.selectable_value(&mut s.json, false, "TXT");
                ui.selectable_value(&mut s.json, true, "JSON");
            });
            ui.checkbox(&mut s.timestamps, "Включать тайм-коды при наличии");
            if s.timestamps {
                timestamp_combo(ui, &mut s.timestamp_format, None);
            }
            ui.checkbox(&mut s.add_model, "Добавлять модель в имя файла");
            ui.weak(s.output.as_ref().map_or_else(
                || "Рядом с исходным файлом".into(),
                |d| d.display().to_string(),
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Выбрать папку").clicked() {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        s.output = Some(d);
                    }
                }
                if s.output.is_some() && ui.button("Сбросить").clicked() {
                    s.output = None;
                }
            });
        });
    }
}
const MOD_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};
fn file_actions(ui: &mut egui::Ui, j: &Job) {
    if ui.button("Копировать путь").clicked() {
        ui.ctx().copy_text(j.path.display().to_string());
        ui.close();
    }
    if let Some(t) = j.versions.last() {
        if ui.button("Копировать последний готовый текст").clicked()
        {
            ui.ctx().copy_text(t.text.clone());
            ui.close();
        }
    }
}
fn title(ui: &mut egui::Ui, name: &str, subtitle: &str) {
    ui.label(RichText::new(name).size(25.).strong());
    if !subtitle.is_empty() {
        ui.weak(subtitle);
    }
    ui.add_space(18.);
}
fn card(ui: &mut egui::Ui, draw: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style())
        .inner_margin(14.)
        .corner_radius(10.)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            draw(ui);
        });
}
fn primary(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(LIGHT_INK))
            .fill(ACCENT)
            .min_size(egui::vec2(105., 32.)),
    )
    .clicked()
}

fn downloaded_bytes(model: &models::Model) -> u64 {
    model_dir()
        .join(model.partial_name())
        .metadata()
        .map(|m| m.len())
        .ok()
        .filter(|n| *n <= model.bytes)
        .unwrap_or(0)
}

fn download_eta(remaining: u64, bytes_per_sec: f64) -> String {
    let seconds = (remaining as f64 / bytes_per_sec).ceil() as u64;
    clock(seconds.saturating_mul(1000))
}

#[test]
fn download_time_rounds_up_and_does_not_wrap_at_midnight() {
    assert_eq!(download_eta(1, 100.), "00:00:01");
    assert_eq!(download_eta(600, 10.), "00:01:00");
    assert_eq!(download_eta(36610, 10.), "01:01:01");
    assert_eq!(download_eta(90000, 1.), "25:00:00");
}

fn navigation(ui: &mut egui::Ui, index: usize, title: &str, selected: bool) -> egui::Response {
    use egui::{Shape, Stroke, pos2, vec2};
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width = ui.available_width().max(
        ui.painter()
            .layout_no_wrap(title.into(), font.clone(), ui.visuals().text_color())
            .size()
            .x
            + 44.,
    );
    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, title));
    let style = ui.style().interact_selectable(&response, selected);
    let painter = ui.painter();
    if selected || response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 8., style.weak_bg_fill);
    }
    if response.has_focus() {
        painter.rect_stroke(rect, 8., Stroke::new(1., ACCENT), egui::StrokeKind::Inside);
    }
    let color = style.text_color();
    let y = rect.center().y;
    painter.text(
        pos2(rect.left() + 35., y),
        egui::Align2::LEFT_CENTER,
        title,
        font,
        color,
    );
    // Logical points scale with the display, independently of installed fonts.
    let center = pos2(rect.left() + 18., y);
    let stroke = Stroke::new(1.6, color);
    let point = |x: f32, y: f32| center + vec2(x, y);
    let line = |coords: &[(f32, f32)]| {
        painter.add(Shape::line(
            coords.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    match index {
        0 => {
            line(&[(-7., 0.), (7., 0.)]);
            line(&[(0., -7.), (0., 7.)]);
        }
        1 => {
            for dy in [-5., 0., 5.] {
                painter.circle_filled(point(-6., dy), 1.2, color);
                line(&[(-2., dy), (7., dy)]);
            }
        }
        2 => {
            let arc = (0..=32)
                .map(|i| {
                    let angle = 3.6 + i as f32 * 5.55 / 32.;
                    point(angle.cos() * 7., angle.sin() * 7.)
                })
                .collect();
            painter.add(Shape::line(arc, stroke));
            line(&[(-7., -7.), (-7., -2.5), (-2.5, -2.5)]);
            line(&[(0., -4.), (0., 0.), (3., 2.)]);
        }
        3 => {
            line(&[(-8., -3.), (0., -7.), (8., -3.), (0., 1.), (-8., -3.)]);
            for dy in [0., 3.] {
                line(&[(-8., dy), (0., dy + 4.), (8., dy)]);
            }
        }
        _ => {
            for (dy, x) in [(-5., -3.), (0., 3.), (5., -1.)] {
                line(&[(-8., dy), (x - 2., dy)]);
                line(&[(x + 2., dy), (8., dy)]);
                painter.circle_stroke(point(x, dy), 1.9, stroke);
            }
        }
    }
    response
}

#[test]
#[ignore = "Uses the installed system font and isolated backend"]
fn scaled_navigation() -> anyhow::Result<()> {
    use egui::{Key, Modifiers};
    let data = root().join(format!("ui-check-{}", std::process::id()));
    let ctx = egui::Context::default();
    let mut app = App::new(Backend::new(data)?, &ctx);
    app.devices = Some(vec![("auto".into(), "Автоматически".into())]);
    fonts(&ctx);
    let modifiers = Modifiers {
        command: true,
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        ..Default::default()
    };
    for (scale, theme, surface, ink) in [
        (1.25, egui::Theme::Light, Color32::WHITE, LIGHT_INK),
        (
            1.5,
            egui::Theme::Dark,
            Color32::from_gray(0x18),
            Color32::WHITE,
        ),
        (2.0, egui::Theme::Light, Color32::WHITE, LIGHT_INK),
    ] {
        for (page, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]
            .into_iter()
            .enumerate()
        {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760., 500.),
                )),
                events: vec![egui::Event::ModifiersChanged(modifiers)],
                system_theme: Some(theme),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            let mut out = ctx.run_ui(input, |ui| {
                app.draw(ui);
                assert_eq!(ctx.theme(), theme);
                assert_eq!(ui.visuals().panel_fill, surface);
                assert_eq!(ui.visuals().text_color(), ink);
            });
            out.textures_delta.clear();
            assert_eq!(app.page, page);
            assert_eq!(out.pixels_per_point, scale);
            assert!(!ctx.tessellate(out.shapes, scale).is_empty());
        }
    }
    Ok(())
}
