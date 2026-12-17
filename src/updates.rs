use eframe::egui;
use semver::Version;
use std::{sync::mpsc, time::Duration};

#[derive(serde::Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

fn latest(body: &[u8]) -> anyhow::Result<Option<Version>> {
    let releases: Vec<Release> = serde_json::from_slice(body)?;
    Ok(releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| Version::parse(r.tag_name.strip_prefix('v')?).ok())
        .filter(|v| v.pre.is_empty())
        .max())
}

fn check() -> anyhow::Result<Option<Version>> {
    let response = reqwest::blocking::Client::builder()
        .user_agent(concat!("GavrikDic/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .build()?
        .get("https://api.github.com/repos/gresaid/GavrikDic/releases?per_page=30")
        .send()?
        .error_for_status()?;
    latest(&response.bytes()?)
}

#[derive(Default)]
pub struct Updates {
    started: bool,
    pending: Option<mpsc::Receiver<anyhow::Result<Option<Version>>>>,
    status: String,
    available: Option<Version>,
}
impl Updates {
    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(check());
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context, enabled: bool) {
        if !self.started {
            self.started = true;
            if enabled && !cfg!(test) {
                self.start(ctx);
            }
        }
        let Some(rx) = &self.pending else { return };
        self.status = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(Ok(Some(v))) if v > Version::parse(env!("CARGO_PKG_VERSION")).unwrap() => {
                self.available = Some(v);
                String::new()
            }
            Ok(Ok(Some(_))) => "Установлена актуальная версия.".into(),
            Ok(Ok(None)) => "Стабильных релизов пока нет.".into(),
            _ => "Не удалось проверить GitHub. Попробуйте позже.".into(),
        };
        self.pending = None;
    }
    pub fn banner(&mut self, ui: &mut egui::Ui) {
        if let Some(v) = self.available.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.hyperlink_to(
                    format!("Доступна версия {v} · Открыть на GitHub"),
                    format!("https://github.com/gresaid/GavrikDic/releases/tag/v{v}"),
                );
                if ui.small_button("Скрыть").clicked() {
                    self.available = None;
                }
            });
        }
    }
    pub fn settings(&mut self, ui: &mut egui::Ui, enabled: &mut bool) {
        ui.strong("Обновления GavrikDic");
        ui.checkbox(enabled, "Проверять при запуске через GitHub");
        ui.weak("Скачивание и установка выполняются вручную.");
        if self.pending.is_some() {
            ui.label("Проверяем обновления…");
        } else if ui.button("Проверить сейчас").clicked() {
            self.start(ui.ctx());
        } else if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }
}

#[test]
fn ignores_cuda_and_preview_releases() {
    let data=br#"[{"tag_name":"cuda-sm89-v1","draft":false,"prerelease":true},{"tag_name":"v0.10.0","draft":false,"prerelease":false},{"tag_name":"v0.9.0","draft":false,"prerelease":false},{"tag_name":"v1.0.0","draft":true,"prerelease":false},{"tag_name":"v2.0.0-beta","draft":false,"prerelease":false}]"#;
    assert_eq!(latest(data).unwrap(), Some(Version::new(0, 10, 0)));
    assert_eq!(latest(b"[]").unwrap(), None);
}

#[test]
#[ignore = "Uses GitHub"]
fn github_feed() {
    check().unwrap();
}
