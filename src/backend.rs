use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

fn write_unique(target: &Path, data: &[u8]) -> Result<PathBuf> {
    let stem = target.file_stem().context("Укажите имя файла")?;
    let ext = target.extension().context("Укажите формат файла")?;
    for n in 0..=u32::MAX {
        let mut path = target.to_owned();
        if n > 0 {
            let mut name = stem.to_owned();
            name.push(format!(" ({n})."));
            name.push(ext);
            path.set_file_name(name);
        }
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(data).and_then(|_| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error.into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("Свободное имя файла не найдено")
}

use crate::models::MODELS;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc};

#[derive(Clone, Default)]
pub struct State {
    pub completed: Option<(u64, i64)>,
    pub jobs: Vec<Job>,
    pub settings: Settings,
    pub message: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub path: PathBuf,
    pub model: usize,
    pub language: String,
    pub status: String,
    pub progress: f32,
    pub detail: String,
    pub versions: Vec<Arc<Transcript>>,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Transcript {
    pub model: usize,
    pub text: String,
    pub segments: Vec<Segment>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    pub text: String,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub check_updates: bool,
    pub completion_sound: bool,
    pub vad: bool,
    pub timestamp_format: TimestampFormat,
    pub device: String,
    pub unload_minutes: u32,
    pub model: usize,
    pub language: String,
    pub auto_start: bool,
    pub auto_export: bool,
    pub json: bool,
    pub timestamps: bool,
    pub theme: String,
    pub output: Option<PathBuf>,
    pub add_model: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            check_updates: true,
            completion_sound: true,
            vad: true,
            timestamp_format: TimestampFormat::Start,
            device: "auto".into(),
            unload_minutes: 5,
            model: 0,
            language: "auto".into(),
            auto_start: false,
            auto_export: false,
            json: false,
            timestamps: false,
            theme: "Системная".into(),
            output: None,
            add_model: false,
        }
    }
}
pub enum Cmd {
    Add(Vec<PathBuf>),
    Settings(Settings),
    Configure(i64, usize, String),
    Start,
    PauseAll,
    Pause(i64),
    Resume(i64),
    Cancel(i64),
    Remove(i64),
    Move(i64, i32),
    Retry(i64, usize),
    Export(i64, usize, PathBuf, bool, bool),
}

pub(crate) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampFormat {
    Start,
    Range,
    Every30,
    Every60,
}

impl TimestampFormat {
    pub fn supported(self, t: &Transcript) -> bool {
        !t.segments.is_empty()
            && (self != Self::Range
                || t.segments
                    .iter()
                    .all(|s| s.end_ms.is_some_and(|end| end >= s.start_ms)))
    }
}

impl Transcript {
    pub fn timed_text(&self, format: TimestampFormat) -> String {
        let interval = match format {
            TimestampFormat::Every30 => 30_000,
            TimestampFormat::Every60 => 60_000,
            _ => 0,
        };
        let ranges = format == TimestampFormat::Range && format.supported(self);
        // Insert marks into the source text so missing or unmatched segments never erase words.
        let mut result = String::with_capacity(self.text.len());
        let mut remaining = self.text.as_str();
        let mut previous = None;
        for segment in &self.segments {
            let phrase = segment.text.trim();
            if phrase.is_empty() {
                continue;
            }
            let Some(index) = remaining.find(phrase) else {
                continue;
            };
            let start = segment.start_ms;
            let prefix = &remaining[..index];
            if previous.is_none_or(|last| start.saturating_sub(last) >= interval) {
                result.push_str(prefix.trim_end());
                if !result.is_empty() {
                    result.push('\n');
                }
                result.push_str(&format!("[{}", clock(start)));
                if let Some(end) = segment.end_ms.filter(|_| ranges) {
                    result.push_str(&format!(" — {}", clock(end)));
                }
                result.push_str("] ");
                previous = Some(start);
            } else {
                result.push_str(prefix);
            }
            result.push_str(phrase);
            remaining = &remaining[index + phrase.len()..];
        }
        result.push_str(remaining);
        result
    }
}

fn export(
    t: &Transcript,
    language: &str,
    target: &Path,
    json: bool,
    times: bool,
    format: TimestampFormat,
) -> Result<PathBuf> {
    let times = times && !t.segments.is_empty();
    let data = if json {
        let mut value = serde_json::json!({
            "schema_version":1,"model":MODELS[t.model].name,
            "language":(language!="auto"&&!language.is_empty()).then_some(language),
            "text":t.text
        });
        if times {
            value["segments"] = serde_json::to_value(&t.segments)?;
        }
        serde_json::to_string_pretty(&value)?
    } else if times {
        t.timed_text(format)
    } else {
        t.text.clone()
    };
    write_unique(
        &target.with_extension(if json { "json" } else { "txt" }),
        data.as_bytes(),
    )
}

#[derive(Default, Serialize, Deserialize)]
struct Checkpoint {
    #[serde(default)]
    vad: Option<bool>,
    offset: u64,
    partial: Transcript,
    fingerprint: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Queue {
    jobs: Vec<Job>,
    last_id: i64,
    checkpoints: BTreeMap<i64, Checkpoint>,
    languages: BTreeMap<i64, Vec<String>>,
}
struct Worker {
    data: PathBuf,
    db: Connection,
    queue: Queue,
    settings: Settings,
    completed: Option<(u64, i64)>,
    started: bool,
    active: Option<i64>,
    timing: Option<(std::time::Instant, u64)>,
    message: String,
}
enum Event {
    Command(Cmd),
    Block(i64, u64, f32, Transcript, mpsc::Sender<bool>),
    Done(i64, Result<()>),
    Stop,
}
pub struct Backend {
    tx: mpsc::Sender<Event>,
    state: Arc<Mutex<Arc<State>>>,
}
impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Stop);
    }
}
impl Backend {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(Event::Command(cmd));
    }
    pub fn snapshot(&self) -> Arc<State> {
        self.state.lock().unwrap().clone()
    }
    pub fn new(root: PathBuf) -> Result<Self> {
        let mut worker = Worker::load(root)?;
        crate::engine::set_idle_minutes(worker.settings.unload_minutes);
        crate::engine::set_device(&worker.settings.device);
        crate::engine::set_vad(worker.settings.vad);
        let state = Arc::new(Mutex::new(Arc::new(worker.snapshot())));
        let (tx, rx) = mpsc::channel();
        let backend = Self {
            tx: tx.clone(),
            state: state.clone(),
        };
        std::thread::Builder::new()
            .name("queue".into())
            .spawn(move || {
                loop {
                    crate::engine::expire_idle();
                    let event = match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok(event) => event,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    if matches!(event, Event::Stop) {
                        break;
                    }
                    let finished = match &event {
                        Event::Done(id, Ok(()))
                            if worker
                                .queue
                                .jobs
                                .iter()
                                .any(|j| j.id == *id && j.status == "Обработка") =>
                        {
                            Some(*id)
                        }
                        _ => None,
                    };
                    let mut ack = None;
                    let result = match event {
                        Event::Command(cmd) => worker.command(cmd),
                        Event::Block(id, next, p, t, reply) => {
                            ack = Some((id, reply));
                            worker.block(id, next, p, t)
                        }
                        Event::Done(id, result) => worker.done(id, result),
                        Event::Stop => break,
                    };
                    if let Err(e) = result {
                        crate::diagnostic("COMMAND_FAILED");
                        worker.message = e.to_string();
                    }
                    if let Err(e) = worker.schedule_and_save(&tx) {
                        crate::diagnostic("SAVE_FAILED");
                        worker.started = false;
                        if let Some(id) = worker.active {
                            if let Ok(job) = worker.job(id) {
                                if job.status == "Обработка" {
                                    job.status = "Пауза".into();
                                }
                            }
                        }
                        worker.message = format!("Не удалось сохранить очередь. {e}");
                    } else if let Some(id) = finished {
                        if worker.finish_batch(id) && !cfg!(test) {
                            crate::sound::play();
                        }
                    }
                    if let Some((id, reply)) = ack {
                        let _ = reply.send(
                            worker.started
                                && worker
                                    .queue
                                    .jobs
                                    .iter()
                                    .any(|j| j.id == id && j.status == "Обработка"),
                        );
                    }
                    let updated = Arc::new(worker.snapshot());
                    *state.lock().unwrap() = updated;
                }
            })?;
        Ok(backend)
    }
}

fn fingerprint(path: &Path, model: usize) -> Result<String> {
    let meta = fs::metadata(path).context("Исходный файл недоступен")?;
    Ok(format!(
        "{}:{:?}:{}",
        meta.len(),
        meta.modified()?,
        MODELS[model].sha256
    ))
}
fn gather(path: PathBuf, files: &mut Vec<PathBuf>) -> Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if !entry.file_type()?.is_symlink() {
                gather(entry.path(), files)?;
            }
        }
    } else {
        files.push(path);
    }
    Ok(())
}
impl Worker {
    fn load(data: PathBuf) -> Result<Self> {
        for dir in ["Database", "Config", "Models", "Temp", "Logs", "Runtime"] {
            fs::create_dir_all(data.join(dir))?;
        }
        let db = Connection::open(data.join("Database/gavrikdic.db"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS queue(id INTEGER PRIMARY KEY, payload TEXT NOT NULL); INSERT OR IGNORE INTO queue VALUES(1,'{}');")?;
        let raw: String =
            db.query_row("SELECT payload FROM queue WHERE id=1", [], |row| row.get(0))?;
        let mut queue: Queue = serde_json::from_str(&raw)?;
        let config = data.join("Config/settings.toml");
        let settings: Settings = if config.exists() {
            toml::from_str(&fs::read_to_string(config)?)?
        } else {
            Settings {
                model: MODELS
                    .iter()
                    .position(|m| data.join("Models").join(m.file).is_file())
                    .unwrap_or(0),
                ..Settings::default()
            }
        };
        ensure!(settings.model < MODELS.len(), "Неизвестная модель");
        for j in &mut queue.jobs {
            ensure!(
                j.model < MODELS.len() && j.versions.iter().all(|t| t.model < MODELS.len()),
                "Неизвестная модель в истории"
            );
            if j.status == "Обработка" {
                j.status = "Пауза".into();
            }
        }
        Ok(Self {
            data,
            db,
            settings,
            queue,
            completed: None,
            started: false,
            active: None,
            timing: None,
            message: String::new(),
        })
    }
    fn finish_batch(&mut self, id: i64) -> bool {
        if self.active.is_some()
            || !self
                .queue
                .jobs
                .iter()
                .any(|j| j.id == id && j.status == "Готово")
        {
            return false;
        }
        self.completed = Some((self.completed.map_or(1, |(n, _)| n + 1), id));
        self.settings.completion_sound
    }
    fn snapshot(&self) -> State {
        State {
            settings: self.settings.clone(),
            completed: self.completed,
            jobs: self.queue.jobs.clone(),
            message: self.message.clone(),
        }
    }
    fn save(&self) -> Result<()> {
        self.db.execute(
            "UPDATE queue SET payload=?1 WHERE id=1",
            [serde_json::to_string(&self.queue)?],
        )?;
        Ok(())
    }
    fn job(&mut self, id: i64) -> Result<&mut Job> {
        self.queue
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .context("Задача не найдена")
    }
    fn command(&mut self, cmd: Cmd) -> Result<()> {
        self.message.clear();
        match cmd {
            Cmd::Settings(settings) => {
                ensure!(settings.model < MODELS.len(), "Неизвестная модель");
                let path = self.data.join("Config/settings.toml");
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, toml::to_string_pretty(&settings)?)?;
                fs::rename(tmp, path)?;
                if self.active.is_none() && settings.vad != self.settings.vad {
                    crate::engine::set_vad(settings.vad);
                }
                if settings.device != self.settings.device {
                    crate::engine::set_device(&settings.device);
                }
                if settings.unload_minutes != self.settings.unload_minutes {
                    crate::engine::set_idle_minutes(settings.unload_minutes);
                }
                self.settings = settings;
            }
            Cmd::Add(paths) => {
                let mut files = vec![];
                for p in paths {
                    gather(p, &mut files)?;
                }
                for path in files {
                    self.queue.last_id += 1;
                    self.queue.jobs.push(Job {
                        id: self.queue.last_id,
                        path,
                        model: self.settings.model,
                        language: self.settings.language.clone(),
                        status: "Ожидание".into(),
                        progress: 0.,
                        detail: String::new(),
                        versions: vec![],
                    });
                }
                if self.settings.auto_start {
                    self.started = true;
                }
            }
            Cmd::Configure(id, m, l) => {
                ensure!(m < MODELS.len(), "Неизвестная модель");
                ensure!(
                    self.active != Some(id) && !self.queue.checkpoints.contains_key(&id),
                    "Сначала отмените текущую обработку"
                );
                let j = self.job(id)?;
                j.model = m;
                j.language = l;
            }
            Cmd::Start => self.started = true,
            Cmd::PauseAll => {
                self.started = false;
                if let Some(id) = self.active {
                    if let Ok(j) = self.job(id) {
                        if j.status == "Обработка" {
                            j.status = "Ожидание".into();
                        }
                    }
                }
            }
            Cmd::Pause(id) => {
                let j = self.job(id)?;
                if matches!(j.status.as_str(), "Обработка" | "Ожидание") {
                    j.status = "Пауза".into();
                }
            }
            Cmd::Resume(id) => {
                let j = self.job(id)?;
                if matches!(j.status.as_str(), "Пауза" | "Ошибка" | "Ожидание") {
                    j.status = "Ожидание".into();
                    self.started = true;
                }
            }
            Cmd::Cancel(id) => {
                let j = self.job(id)?;
                if j.status != "Готово" {
                    j.status = "Отменено".into();
                    j.progress = 0.;
                    j.detail.clear();
                    self.queue.checkpoints.remove(&id);
                }
            }
            Cmd::Remove(id) => {
                self.queue.checkpoints.remove(&id);
                let j = self.job(id)?;
                if j.versions.is_empty() {
                    self.queue.jobs.retain(|j| j.id != id);
                    self.queue.languages.remove(&id);
                } else {
                    j.status = "Готово".into();
                    j.progress = 1.;
                    j.detail.clear();
                }
            }
            Cmd::Move(id, delta) => {
                let v = &mut self.queue.jobs;
                if let Some(i) = v.iter().position(|j| j.id == id) {
                    let to = i.saturating_add_signed(delta as isize).min(v.len() - 1);
                    let j = v.remove(i);
                    v.insert(to, j);
                }
            }
            Cmd::Retry(id, m) => {
                ensure!(
                    m < MODELS.len() && self.active != Some(id),
                    "Дождитесь остановки задачи"
                );
                self.queue.checkpoints.remove(&id);
                let j = self.job(id)?;
                j.status = "Ожидание".into();
                j.model = m;
                j.progress = 0.;
                j.detail.clear();
                self.started = true;
            }
            Cmd::Export(id, v, path, json, times) => {
                let t = self
                    .job(id)?
                    .versions
                    .get(v)
                    .context("Нет такой версии")?
                    .clone();
                self.export_version(id, v, &t, &path, json, times)?;
            }
        }
        Ok(())
    }
    fn export_version(
        &mut self,
        id: i64,
        v: usize,
        t: &Transcript,
        path: &Path,
        json: bool,
        times: bool,
    ) -> Result<()> {
        let lang = self
            .queue
            .languages
            .get(&id)
            .and_then(|l| l.get(v))
            .map_or("auto", String::as_str);
        let output = export(t, lang, path, json, times, self.settings.timestamp_format)?;
        self.message = format!("Сохранено в {}", output.display());
        Ok(())
    }

    fn schedule_and_save(&mut self, tx: &mpsc::Sender<Event>) -> Result<()> {
        if self.active.is_some() || !self.started {
            return self.save();
        }
        for j in &mut self.queue.jobs {
            if j.status != "Ожидание" {
                continue;
            }
            let id = j.id;
            let model = j.model;
            let cp = self.queue.checkpoints.entry(id).or_default();
            let check = (|| -> Result<()> {
                ensure!(
                    self.data.join("Models").join(MODELS[model].file).is_file(),
                    "Установите выбранную модель"
                );
                let current = fingerprint(&j.path, model)?;
                ensure!(
                    cp.offset == 0 || cp.fingerprint == current,
                    "Источник изменился. Запустите распознавание заново"
                );
                cp.fingerprint = current;
                Ok(())
            })();
            if let Err(e) = check {
                j.status = "Ошибка".into();
                crate::diagnostic("TRANSCRIPTION_FAILED");
                j.detail = e.to_string();
                continue;
            }
            j.status = "Обработка".into();
            j.detail.clear();
            let path = j.path.clone();
            let language = j.language.clone();
            let offset = cp.offset;
            crate::engine::set_vad(*cp.vad.get_or_insert(self.settings.vad));
            // Never start inference before the queue and resume position are durable.
            if let Err(error) = self.save() {
                self.job(id)?.status = "Пауза".into();
                self.started = false;
                return Err(error);
            }
            self.active = Some(id);
            self.timing = Some((std::time::Instant::now(), offset));
            let tx = tx.clone();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    crate::engine::run(&path, model, &language, offset, |next, p, t| {
                        let (reply, rx) = mpsc::channel();
                        tx.send(Event::Block(id, next, p, t, reply)).is_ok()
                            && rx.recv().unwrap_or(false)
                    })
                })
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Ошибка движка распознавания")));
                let _ = tx.send(Event::Done(id, result));
            });
            return Ok(());
        }
        self.started = false;
        self.save()
    }
    fn block(&mut self, id: i64, next: u64, p: f32, t: Transcript) -> Result<()> {
        let Some(cp) = self.queue.checkpoints.get_mut(&id) else {
            return Ok(());
        };
        cp.offset = next;
        if !cp.partial.text.is_empty() && !t.text.is_empty() {
            cp.partial.text.push(' ');
        }
        cp.partial.text.push_str(&t.text);
        cp.partial.segments.extend(t.segments);
        let timing = self.timing;
        let j = self.job(id)?;
        j.progress = if p.is_finite() { p.clamp(0., 1.) } else { 0. };
        j.detail = format!("Обработано {}", clock(next));
        if p.is_finite() && p > 0. && p < 0.999 {
            j.detail.push_str(&format!(
                " / {}",
                clock((next as f64 / p as f64).round() as u64)
            ));
        }
        if let Some((start, base)) = timing {
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let speed = next.saturating_sub(base) as f64 / (1000. * elapsed);
            j.detail.push_str(&format!(
                " · Прошло {} · {:.1}×",
                clock((elapsed * 1000.) as u64),
                speed
            ));
            if speed > 0. && p > 0. && p < 1. {
                let remaining = (next as f64 / p as f64 - next as f64) / speed;
                j.detail
                    .push_str(&format!(" · Осталось ≈ {}", clock(remaining as u64)));
            }
        }
        Ok(())
    }
    fn done(&mut self, id: i64, result: Result<()>) -> Result<()> {
        self.active = None;
        let Some(j) = self.queue.jobs.iter_mut().find(|j| j.id == id) else {
            return Ok(());
        };
        if j.status != "Обработка" {
            return Ok(());
        }
        if let Err(e) = result {
            j.status = "Ошибка".into();
            crate::diagnostic("TRANSCRIPTION_FAILED");
            j.detail = e.to_string();
            return Ok(());
        }
        let mut t = self
            .queue
            .checkpoints
            .remove(&id)
            .context("Нет результата")?
            .partial;
        t.model = j.model;
        j.status = "Готово".into();
        j.progress = 1.;
        j.detail.clear();
        self.queue
            .languages
            .entry(id)
            .or_default()
            .push(j.language.clone());
        let v = j.versions.len();
        let t = Arc::new(t);
        j.versions.push(Arc::clone(&t));
        let settings = &self.settings;
        if settings.auto_export {
            let mut name = j.path.file_stem().context("Нет имени файла")?.to_owned();
            if settings.add_model {
                name.push(format!(" - {}", MODELS[t.model].name));
            }
            name.push(".txt");
            let target = settings
                .output
                .as_deref()
                .or(j.path.parent())
                .context("Выберите папку")?
                .join(name);
            self.save()?;
            self.export_version(
                id,
                v,
                &t,
                &target,
                self.settings.json,
                self.settings.timestamps,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crash_and_full_disk() -> Result<()> {
        const CHILD: &str = "GAVRIK_CRASH_FIXTURE";
        if let Some(path) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(path);
            let mut w = Worker::load(dir.clone())?;
            let source = dir.join("sample.wav");
            fs::write(&source, b"fixture")?;
            fs::write(dir.join("Models").join(MODELS[w.settings.model].file), [])?;
            w.command(Cmd::Add(vec![source.clone()]))?;
            w.job(1)?.status = "Обработка".into();
            w.queue.checkpoints.insert(
                1,
                Checkpoint {
                    fingerprint: fingerprint(&source, w.settings.model)?,
                    ..Default::default()
                },
            );
            w.block(
                1,
                4200,
                0.5,
                Transcript {
                    text: "Начало".into(),
                    ..Default::default()
                },
            )?;
            w.save()?;
            w.block(
                1,
                5200,
                0.6,
                Transcript {
                    text: "Не сохранено".into(),
                    ..Default::default()
                },
            )?;
            std::process::exit(42);
        }
        let dir = std::env::temp_dir().join(format!("gavrik-crash-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "backend::tests::crash_and_full_disk"])
            .env(CHILD, &dir)
            .status()?;
        assert_eq!(status.code(), Some(42));
        let mut w = Worker::load(dir.clone())?;
        assert_eq!(w.job(1)?.status, "Пауза");
        assert_eq!(w.queue.checkpoints[&1].partial.text, "Начало");
        assert_eq!(w.queue.checkpoints[&1].offset, 4200);
        let pages: i64 = w.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        w.db.execute_batch(&format!("PRAGMA max_page_count={pages}"))?;
        w.queue.checkpoints.get_mut(&1).unwrap().partial.text = "x".repeat(100_000);
        w.command(Cmd::Resume(1))?;
        let (tx, _rx) = mpsc::channel();
        let err = w.schedule_and_save(&tx).unwrap_err();
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .unwrap()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::DiskFull)
        );
        assert!(w.active.is_none() && !w.started);
        drop(w);
        let mut w = Worker::load(dir.clone())?;
        assert_eq!(w.queue.checkpoints[&1].partial.text, "Начало");
        fs::write(dir.join("sample.wav"), b"changed source")?;
        w.command(Cmd::Resume(1))?;
        w.schedule_and_save(&tx)?;
        assert_eq!(w.job(1)?.status, "Ошибка");
        assert!(w.active.is_none());
        drop(w);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn only_last_success_notifies() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("gavrik-sound-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let mut w = Worker::load(dir.clone())?;
        w.command(Cmd::Add(vec![dir.join("a.wav"), dir.join("b.wav")]))?;
        w.job(1)?.status = "Готово".into();
        w.active = Some(2);
        assert!(!w.finish_batch(1));
        assert!(w.completed.is_none());
        w.active = None;
        for status in ["Пауза", "Ошибка", "Отменено", "Ожидание"] {
            w.job(2)?.status = status.into();
            assert!(!w.finish_batch(2));
            assert!(w.completed.is_none());
        }
        w.job(2)?.status = "Готово".into();
        assert!(w.finish_batch(2));
        assert_eq!(w.completed, Some((1, 2)));
        w.settings.completion_sound = false;
        assert!(!w.finish_batch(2));
        assert_eq!(w.completed, Some((2, 2)));
        w.save()?;
        drop(w);
        let w = Worker::load(dir.clone())?;
        assert!(w.completed.is_none());
        drop(w);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn old_settings_use_five_minute_timeout() -> Result<()> {
        let settings: Settings = toml::from_str("model = 3")?;
        assert_eq!(settings.unload_minutes, 5);
        assert!(settings.vad);
        assert!(settings.completion_sound);
        assert!(settings.timestamp_format == TimestampFormat::Start);
        assert_eq!(settings.device, "auto");
        assert_eq!(settings.model, 3);
        Ok(())
    }
    #[test]
    fn device_survives_toml_roundtrip() -> Result<()> {
        for key in ["auto", "cpu", "cuda:1"] {
            let settings = Settings {
                device: key.into(),
                ..Settings::default()
            };
            let restored: Settings = toml::from_str(&toml::to_string_pretty(&settings)?)?;
            assert_eq!(restored.device, key);
        }
        Ok(())
    }
    #[test]
    fn idle_timeout_survives_toml_roundtrip() -> Result<()> {
        for unload_minutes in [0, 5, 15, 30, u32::MAX] {
            let settings = Settings {
                unload_minutes,
                ..Settings::default()
            };
            let restored: Settings = toml::from_str(&toml::to_string_pretty(&settings)?)?;
            assert_eq!(restored.unload_minutes, unload_minutes);
        }
        Ok(())
    }
    #[test]
    fn timed_text_keeps_missing_words_and_uses_real_boundaries() {
        use TimestampFormat::*;
        let mut t = Transcript {
            text: "До раз два три после".into(),
            segments: [(1_000, "раз"), (32_000, "два"), (66_000, "три")]
                .into_iter()
                .map(|(start_ms, text)| Segment {
                    start_ms,
                    end_ms: Some(start_ms + 1000),
                    text: text.into(),
                })
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            t.timed_text(Every60),
            "До\n[00:00:01] раз два\n[00:01:06] три после"
        );
        assert_eq!(
            t.timed_text(Every30),
            "До\n[00:00:01] раз\n[00:00:32] два\n[00:01:06] три после"
        );
        assert!(t.timed_text(Range).contains("[00:00:01 — 00:00:02] раз"));
        t.segments[1].end_ms = None;
        t.segments[1].text = "unknown".into();
        assert!(!Range.supported(&t));
        assert_eq!(t.timed_text(Range), t.timed_text(Start));
        assert!(t.timed_text(Start).contains("раз два"));
    }
    #[test]
    fn export_preserves_existing_file_and_omits_missing_timing() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("gavrik-export-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let t = Transcript {
            text: "Тест".into(),
            ..Default::default()
        };
        let first = export(
            &t,
            "auto",
            &dir.join("lecture.01.json"),
            true,
            true,
            TimestampFormat::Start,
        )?;
        let second = export(&t, "ru", &first, true, true, TimestampFormat::Range)?;
        assert_eq!(second, dir.join("lecture.01 (1).json"));
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&first)?)?;
        assert!(value.get("segments").is_none() && value["language"].is_null());
        fs::remove_file(first)?;
        fs::remove_file(second)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
    #[test]
    fn resume_after_restart_keeps_private_checkpoint() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("gavrik-resume-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let mut worker = Worker::load(dir.clone())?;
        worker.command(Cmd::Add(vec![dir.join("sample.wav")]))?;
        worker.job(1)?.status = "Обработка".into();
        worker.queue.checkpoints.insert(
            1,
            Checkpoint {
                vad: Some(false),
                ..Default::default()
            },
        );
        worker.block(
            1,
            4200,
            0.5,
            Transcript {
                text: "Начало".into(),
                ..Default::default()
            },
        )?;
        worker.save()?;
        drop(worker);
        let worker = Worker::load(dir.clone())?;
        assert_eq!(worker.queue.checkpoints[&1].offset, 4200);
        assert_eq!(worker.queue.checkpoints[&1].vad, Some(false));
        assert_eq!(worker.queue.jobs[0].status, "Пауза");
        assert!(worker.snapshot().jobs[0].versions.is_empty());
        drop(worker);
        fs::remove_file(dir.join("Database/gavrikdic.db"))?;
        for folder in ["Database", "Config", "Models", "Temp", "Logs", "Runtime"] {
            fs::remove_dir(dir.join(folder))?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }
}
