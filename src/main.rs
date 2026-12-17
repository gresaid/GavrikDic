#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[cfg(all(windows, feature = "dynamic-backends"))]
mod accelerator;
mod backend;
mod devices;
mod engine;
mod models;
mod sound;
mod ui;
mod updates;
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
    #[cfg(all(windows, feature = "dynamic-backends"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--install-cuda")) {
        let dir = std::env::args_os()
            .nth(2)
            .ok_or_else(|| anyhow::anyhow!("Укажите каталог пакета CUDA"))?;
        return accelerator::install(std::path::Path::new(&dir));
    }
    devices::init().inspect_err(|e| {
        rfd::MessageDialog::new()
            .set_title("GavrikDic")
            .set_description(e.to_string())
            .show();
    })?;
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--devices")) {
        for (key, name) in devices::choices() {
            println!("{key} {name}");
        }
        return Ok(());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--smoke")) {
        let path = PathBuf::from(
            std::env::args_os()
                .nth(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите файл"))?,
        );
        let index = std::env::args_os()
            .nth(3)
            .map(|v| v.to_string_lossy().parse::<usize>())
            .transpose()?
            .unwrap_or(3);
        engine::set_device(&std::env::args().nth(4).unwrap_or_else(|| "auto".into()));
        for pass in 1..=2 {
            let start = std::time::Instant::now();
            engine::run(&path, index, "auto", 0, |_, _, t| {
                if pass == 1 && !t.text.is_empty() {
                    println!("{} | {} segments", t.text, t.segments.len());
                }
                true
            })?;
            anyhow::ensure!(engine::resident() == Some(index), "Модель не сохранена");
            println!("{}", engine::device_status());
            println!("pass {pass}: {:.3}s", start.elapsed().as_secs_f64());
        }
        engine::set_idle_minutes(0);
        anyhow::ensure!(engine::resident().is_none(), "Модель не выгружена");
        return Ok(());
    }
    let backend = Backend::new(data)?;
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!(
                "../assets/GavrikDic.png"
            ))?)
            .with_inner_size([1000., 680.])
            .with_min_inner_size([760., 500.]),
        ..Default::default()
    };
    eframe::run_native(
        "GavrikDic",
        opts,
        Box::new(move |cc| {
            fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(backend, &cc.egui_ctx)))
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
    let loads = engine::load_count();
    backend.send(Cmd::Add(vec![media.clone(), media.clone()]));
    backend.send(Cmd::Start);
    let start = Instant::now();
    loop {
        let s = backend.snapshot();
        assert!(start.elapsed() < Duration::from_secs(120), "{}", s.message);
        if let Some(j) = s.jobs.first() {
            assert_ne!(j.status, "Ошибка", "{}", j.detail);
            if let Some(second) = s.jobs.get(1) {
                assert_ne!(second.status, "Ошибка", "{}", second.detail);
            }
            if s.jobs.len() == 2 && s.jobs.iter().all(|item| item.status == "Готово") {
                assert_eq!(s.completed, Some((1, s.jobs[1].id)));
                assert_eq!(engine::load_count(), loads + 1);
                assert_eq!(s.jobs[1].versions[0].text, j.versions[0].text);
                engine::simulate_idle(Duration::from_secs(301));
                engine::expire_idle();
                assert_eq!(engine::resident(), None);
                let t = &j.versions[0];
                assert!(!t.text.is_empty() && !t.segments.is_empty());
                assert!(
                    t.segments
                        .windows(2)
                        .all(|w| w[0].start_ms <= w[1].start_ms)
                );
                assert!(
                    t.segments
                        .iter()
                        .all(|s| s.end_ms.is_none_or(|end| end >= s.start_ms))
                );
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

#[test]
#[ignore = "Requires installed GigaAM, GAVRIK_TEST_MEDIA and a silent video without audio"]
fn queue_stress() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let data = root().join(format!("stress-{}", std::process::id()));
    let media = PathBuf::from(std::env::var_os("GAVRIK_TEST_MEDIA").unwrap());
    let video = PathBuf::from(std::env::var_os("GAVRIK_TEST_VIDEO").unwrap());
    assert!(video.is_file());
    let backend = Backend::new(data.clone())?;
    let file = models::MODELS[3].file;
    std::fs::hard_link(model_dir().join(file), data.join("Models").join(file))?;
    let bad = data.join("broken.mp4");
    std::fs::write(&bad, b"invalid media")?;
    backend.send(Cmd::Settings(Settings {
        model: 3,
        auto_export: false,
        device: "auto".into(),
        ..Default::default()
    }));
    backend.send(Cmd::Add(vec![data.join("missing.wav"), bad, video]));
    backend.send(Cmd::Add(vec![media; 64]));
    backend.send(Cmd::Start);
    let start = Instant::now();
    let mut count = 0;
    let mut loads = None;
    loop {
        let state = backend.snapshot();
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "{}",
            state.message
        );
        if state.jobs.len() == 67 {
            for j in &state.jobs[3..] {
                assert_ne!(j.status, "Ошибка", "{}", j.detail);
            }
            let n = state.jobs[3..]
                .iter()
                .filter(|j| j.status == "Готово")
                .count();
            if count != n {
                count = n;
                assert_eq!(
                    *loads.get_or_insert(engine::load_count()),
                    engine::load_count()
                );
                if count % 8 == 0 {
                    println!("completed {count} {}", engine::device_status());
                }
            }
            if n == 64 {
                assert!(
                    state.jobs[..3]
                        .iter()
                        .all(|j| j.status == "Ошибка" && j.versions.is_empty())
                );
                let first = &state.jobs[3].versions[0];
                assert!(!first.text.is_empty());
                assert!(
                    state.jobs[3..]
                        .iter()
                        .all(|j| j.versions[0].text == first.text)
                );
                assert_eq!(engine::resident(), Some(3));
                engine::simulate_idle(Duration::from_secs(301));
                std::thread::sleep(Duration::from_secs(2));
                assert_eq!(engine::resident(), None);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}
