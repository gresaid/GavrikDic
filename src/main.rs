#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod backend;
mod engine;
mod models;
mod ui;
use backend::*;
use eframe::egui;
use std::path::PathBuf;

fn root() -> PathBuf {
    let exe = std::env::current_exe().expect("Не удалось определить каталог приложения");
    let dir = exe.parent().unwrap();
    if cfg!(target_os = "macos") && dir.ends_with("Contents/MacOS") {
        return dir.ancestors().nth(3).unwrap().into();
    }
    dir.into()
}
fn model_dir() -> PathBuf {
    root().join("Data/Models")
}
fn fonts(ctx: &egui::Context) {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let names = if cfg!(windows) {
        ["Segoe UI", "Arial"]
    } else {
        [".AppleSystemUIFont", "Helvetica Neue"]
    };
    for name in names {
        let Some(id) = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            ..Default::default()
        }) else {
            continue;
        };
        if let Some(data) = db.with_face_data(id, |bytes, index| {
            let mut f = egui::FontData::from_owned(bytes.to_vec());
            f.index = index;
            f
        }) {
            let mut defs = egui::FontDefinitions::default();
            defs.font_data.insert("system".into(), data.into());
            defs.families
                .get_mut(&egui::FontFamily::Proportional)
                .unwrap()
                .insert(0, "system".into());
            ctx.set_fonts(defs);
            break;
        }
    }
}
fn main() -> anyhow::Result<()> {
    let data = root().join("Data");
    for sub in ["Models", "Database", "Config", "Temp", "Logs"] {
        if let Err(e) = std::fs::create_dir_all(data.join(sub)) {
            rfd::MessageDialog::new()
                .set_title("GavrikDic")
                .set_description("Переместите приложение в папку с правом записи.")
                .show();
            return Err(e.into());
        }
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--smoke")) {
        let path = PathBuf::from(std::env::args_os().nth(2).expect("Укажите файл"));
        return engine::run(&path, 3, "auto", 0, |_, _, t| {
            println!("{} | {} segments", t.text, t.segments.len());
            true
        });
    }
    let backend = Backend::new(data)?;
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000., 680.])
            .with_min_inner_size([760., 500.]),
        ..Default::default()
    };
    eframe::run_native(
        "GavrikDic",
        opts,
        Box::new(move |cc| {
            fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(cc, backend)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

#[test]
#[ignore = "Requires GAVRIK_TEST_MEDIA and an installed GigaAM in the test binary model directory"]
fn media_to_documents() -> anyhow::Result<()> {
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let data = root().join(format!("integration-{}", std::process::id()));
    let media = PathBuf::from(std::env::var_os("GAVRIK_TEST_MEDIA").expect("GAVRIK_TEST_MEDIA"));
    let backend = Backend::new(data.clone())?;
    fs::hard_link(
        model_dir().join(models::MODELS[3].file),
        data.join("Models").join(models::MODELS[3].file),
    )?;
    backend.send(Cmd::Settings(Settings {
        model: 3,
        auto_export: true,
        output: Some(data.clone()),
        timestamps: true,
        ..Default::default()
    }));
    backend.send(Cmd::Add(vec![media.clone()]));
    backend.send(Cmd::Start);
    let start = Instant::now();
    loop {
        let s = backend.snapshot();
        assert!(start.elapsed() < Duration::from_secs(120), "{}", s.message);
        if let Some(j) = s.jobs.first() {
            assert_ne!(j.status, "Ошибка", "{}", j.detail);
            if j.status == "Готово" {
                let t = &j.versions[0];
                assert!(!t.text.is_empty() && !t.segments.is_empty());
                assert!(
                    fs::read_to_string(data.join(format!(
                        "{}.txt",
                        media.file_stem().unwrap().to_string_lossy()
                    )))?
                    .contains(&t.segments[0].text)
                );
                backend.send(Cmd::Export(j.id, 0, data.join("out.json"), true, true));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100))
    }
    while !data.join("out.json").exists() && start.elapsed() < Duration::from_secs(125) {
        std::thread::sleep(Duration::from_millis(50))
    }
    drop(backend);
    let reopened = Backend::new(data.clone())?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(data.join("out.json"))?)?;
    assert_eq!(saved["text"], reopened.snapshot().jobs[0].versions[0].text);
    Ok(())
}

// Accept only fixed internal event codes, never a path, transcript or native error message.
fn diagnostic(code: &'static str) {
    use std::{fs, io::Write, time::SystemTime};
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = LOCK.lock() else { return };
    let dir = root().join("Data/Logs");
    let path = dir.join("errors.log");
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let line = format!("{now} ERROR {code}\n");
    if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > 5_000_000)
        && fs::rename(&path, dir.join("previous.log")).is_err()
    {
        return;
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}
