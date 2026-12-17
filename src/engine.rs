use crate::{Segment, Transcript, model_dir, models::MODELS, root};
use anyhow::{Context, Result, ensure};
use std::sync::{
    Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::{Duration, Instant};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
};

use transcribe_cpp::{Model, RunOptions, TimestampKind};

fn tool(name: &str) -> Command {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut path = root().join("Bin").join(&file);
    if cfg!(target_os = "macos") && !path.exists() {
        path = std::env::current_exe().unwrap().with_file_name(&file)
    }
    let mut cmd = if path.is_file() {
        Command::new(path)
    } else {
        Command::new(file)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}
fn duration(path: &Path) -> Option<f32> {
    let out = tool("ffprobe")
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    let secs = std::str::from_utf8(&out.stdout)
        .ok()?
        .trim()
        .parse::<f32>()
        .ok()?;
    (secs > 0.).then_some(secs * 1000.)
}
mod vad;
pub fn set_vad(enabled: bool) {
    vad::set_enabled(enabled)
}
const RATE: usize = 16000;
const BLOCK: usize = RATE * 28;
// A substantial pause lets auto-detection reconsider the language.
// Require speech on both sides so leading/trailing silence cannot create a job.
fn speech_boundary(samples: &[f32]) -> Option<usize> {
    const FRAME: usize = RATE / 50;
    let mut voiced = 0;
    let mut quiet = 0;
    for (i, frame) in samples.chunks_exact(FRAME).enumerate() {
        if frame.iter().map(|x| x * x).sum::<f32>() < 0.000025 * FRAME as f32 {
            quiet += 1;
        } else {
            if voiced >= 30 && quiet >= 40 && samples.len() - i * FRAME >= RATE {
                return Some((i - quiet / 2) * FRAME);
            }
            voiced += 1;
            quiet = 0;
        }
    }
    None
}

#[test]
fn split_between_utterances_only() {
    let mut samples = vec![0.; RATE * 7];
    samples[RATE..RATE * 2].fill(0.12);
    assert_eq!(speech_boundary(&samples), None);
    samples[3 * RATE..5 * RATE].fill(0.12);
    assert_eq!(speech_boundary(&samples), Some(5 * RATE / 2));
}

// Prefer a quiet 200 ms window in the last 8 seconds.
fn boundary(samples: &[f32]) -> usize {
    if samples.len() < BLOCK {
        return samples.len();
    }
    let window = RATE / 5;
    let mut end = BLOCK;
    let mut best = 0.0001;
    for (i, s) in samples[20 * RATE..BLOCK].chunks_exact(window).enumerate() {
        let energy = s.iter().map(|x| x * x).sum::<f32>() / window as f32;
        if energy <= best {
            best = energy;
            end = 20 * RATE + i * window + window / 2
        }
    }
    end
}
static DEVICE: Mutex<String> = Mutex::new(String::new());
static STATUS: Mutex<String> = Mutex::new(String::new());

pub fn set_device(key: &str) {
    *DEVICE.lock().unwrap() = key.to_owned();
    if let Ok(mut slot) = CACHE.try_lock() {
        if slot.as_ref().is_some_and(|entry| entry.requested != key) {
            *slot = None;
        }
        STATUS.lock().unwrap().clear();
    }
}
pub fn device_status() -> String {
    let label = STATUS.lock().unwrap();
    if label.is_empty() {
        "Устройство будет определено при запуске задачи".into()
    } else {
        format!("Последний запуск — {label}")
    }
}

struct Cached {
    requested: String,
    actual: String,
    index: usize,
    modified: Option<std::time::SystemTime>,
    model: Model,
    finished: Instant,
}
#[cfg(test)]
static LOADS: AtomicU32 = AtomicU32::new(0);
static IDLE: AtomicU32 = AtomicU32::new(5);
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

#[cfg(test)]
pub fn load_count() -> u32 {
    LOADS.load(Ordering::Relaxed)
}
#[cfg(test)]
pub fn simulate_idle(duration: Duration) {
    CACHE.lock().unwrap().as_mut().unwrap().finished -= duration;
}

fn expired(minutes: u32, elapsed: Duration) -> bool {
    minutes != u32::MAX && elapsed >= Duration::from_secs(minutes as u64 * 60)
}
pub fn set_idle_minutes(minutes: u32) {
    IDLE.store(minutes, Ordering::Relaxed);
    expire_idle();
}
pub fn expire_idle() {
    if let Ok(mut slot) = CACHE.try_lock() {
        if slot
            .as_ref()
            .is_some_and(|x| expired(IDLE.load(Ordering::Relaxed), x.finished.elapsed()))
        {
            *slot = None;
        }
    }
}
pub fn evict(index: usize) -> bool {
    let Ok(mut slot) = CACHE.try_lock() else {
        return false;
    };
    if slot.as_ref().is_some_and(|x| x.index == index) {
        *slot = None;
    }
    true
}
pub fn resident() -> Option<usize> {
    CACHE.try_lock().ok()?.as_ref().map(|x| x.index)
}

#[test]
fn idle_policy() {
    assert!(expired(0, Duration::ZERO));
    assert!(!expired(5, Duration::from_secs(299)));
    assert!(expired(5, Duration::from_secs(300)));
    assert!(!expired(u32::MAX, Duration::MAX));
}

pub fn run(
    path: &Path,
    model: usize,
    language: &str,
    offset_ms: u64,
    mut callback: impl FnMut(u64, f32, Transcript) -> bool,
) -> Result<()> {
    let spec = MODELS.get(model).context("Неизвестная модель")?;
    let file = model_dir().join(spec.file);
    ensure!(file.is_file(), "Сначала установите модель {}", spec.name);
    let meta = file.metadata()?;
    ensure!(meta.len() == spec.bytes, "Проверьте размер файла модели");
    let modified = meta.modified().ok();
    // Only the inference worker blocks here. UI and queue control use try_lock.
    let mut slot = CACHE.lock().unwrap_or_else(|e| {
        CACHE.clear_poison();
        e.into_inner()
    });
    let requested = DEVICE.lock().unwrap().clone();
    let cached = slot.take().filter(|x| {
        x.requested == requested
            && x.index == model
            && x.modified == modified
            && !expired(IDLE.load(Ordering::Relaxed), x.finished.elapsed())
    });
    let (mut net, mut actual) = match cached {
        Some(entry) => (entry.model, entry.actual),
        None => {
            #[cfg(test)]
            LOADS.fetch_add(1, Ordering::Relaxed);
            crate::devices::load(
                &file,
                if requested.is_empty() {
                    "auto"
                } else {
                    &requested
                },
            )?
        }
    };
    *STATUS.lock().unwrap() = actual.clone();
    let mut resume = offset_ms;
    let mut result = transcribe(&net, path, model, language, offset_ms, |next, p, t| {
        resume = next;
        callback(next, p, t)
    });
    // A recoverable inference error must not duplicate already committed blocks.
    if requested == "auto"
        && net.backend() != "cpu"
        && result
            .as_ref()
            .is_err_and(|e| e.is::<transcribe_cpp::Error>())
    {
        drop(net);
        crate::diagnostic("GPU_INFERENCE_FAILED");
        let (cpu, label) = crate::devices::load(&file, "cpu")?;
        net = cpu;
        actual = format!("{label} · Переход на CPU после ошибки GPU");
        *STATUS.lock().unwrap() = actual.clone();
        result = transcribe(&net, path, model, language, resume, &mut callback);
    }
    if result.is_ok() && IDLE.load(Ordering::Relaxed) != 0 && *DEVICE.lock().unwrap() == requested {
        *slot = Some(Cached {
            index: model,
            requested,
            actual,
            modified,
            model: net,
            finished: Instant::now(),
        });
    }
    result
}

fn transcribe(
    net: &Model,
    path: &Path,
    model: usize,
    language: &str,
    offset_ms: u64,
    mut callback: impl FnMut(u64, f32, Transcript) -> bool,
) -> Result<()> {
    let caps = net.capabilities()?;
    let mut session = net.session()?;
    let opts = RunOptions {
        language: (language != "auto").then(|| language.to_owned()),
        timestamps: caps.max_timestamp_kind,
        ..Default::default()
    };
    let mut detector = vad::open()?;
    let total = duration(path);
    let mut child = tool("ffmpeg")
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-nostdin",
            "-xerror",
            "-ss",
            &format!("{}.{:03}", offset_ms / 1000, offset_ms % 1000),
            "-i",
        ])
        .arg(path)
        .args([
            "-map", "0:a:0", "-ac", "1", "-ar", "16000", "-f", "f32le", "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Не удалось запустить FFmpeg")?;
    let mut pipe = child.stdout.take().unwrap();
    let mut decoded = false;
    let result = (|| -> Result<bool> {
        let mut pos = offset_ms;
        let mut pcm = Vec::with_capacity(BLOCK);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            (&mut pipe)
                .take(((BLOCK - pcm.len()) * 4) as u64)
                .read_to_end(&mut bytes)?;
            pcm.extend(
                bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap())),
            );
            if pcm.is_empty() {
                break;
            }
            decoded = true;
            let (consumed, ranges) = if let Some(detector) = &mut detector {
                vad::plan(detector, &pcm)?
            } else {
                let n = if language == "auto" {
                    speech_boundary(&pcm).unwrap_or_else(|| boundary(&pcm))
                } else {
                    boundary(&pcm)
                };
                (n, vec![0..n])
            };
            let base = pos;
            let stop = base + consumed as u64 / 16;
            for range in ranges {
                pos = base + range.start as u64 / 16;
                let next = base + range.end as u64 / 16;
                #[cfg(test)]
                if net.backend() != "cpu" && FAIL_GPU.replace(false) {
                    return Err(transcribe_cpp::Error::OutOfMemory("test".into()).into());
                }
                let output = session.run(&pcm[range], &opts)?;
                let mut segments = vec![];
                if output.timestamp_kind != TimestampKind::None {
                    for seg in &output.segments {
                        if seg.t0_ms >= 0 && !seg.text.trim().is_empty() {
                            segments.push(Segment {
                                start_ms: pos + seg.t0_ms as u64,
                                end_ms: (seg.t1_ms >= seg.t0_ms).then(|| pos + seg.t1_ms as u64),
                                text: seg.text.trim().into(),
                            });
                        }
                    }
                }
                if segments.is_empty()
                    && output.timestamp_kind != TimestampKind::None
                    && !output.text.trim().is_empty()
                {
                    let span = output
                        .words
                        .iter()
                        .map(|x| (x.t0_ms, x.t1_ms))
                        .filter(|x| x.0 >= 0)
                        .chain(
                            output
                                .tokens
                                .iter()
                                .map(|x| (x.t0_ms, x.t1_ms))
                                .filter(|x| x.0 >= 0),
                        )
                        .fold(None, |acc: Option<(i64, i64)>, (a, b)| {
                            Some(acc.map_or((a, b), |(l, r)| (l.min(a), r.max(b))))
                        });
                    if let Some((a, b)) = span {
                        segments.push(Segment {
                            start_ms: pos + a as u64,
                            end_ms: (b >= a).then(|| pos + b as u64),
                            text: output.text.trim().into(),
                        });
                    }
                }

                // Decoders may pad the last frame. Keep native marks within the audio.
                let limit = total
                    .map_or(next, |ms| next.min(ms.round() as u64))
                    .max(pos);
                for segment in &mut segments {
                    segment.start_ms = segment.start_ms.min(limit);
                    segment.end_ms = segment.end_ms.map(|t| t.min(limit));
                }
                pos = next;
                let t = Transcript {
                    model,
                    text: output.text.trim().into(),
                    segments,
                };
                if !callback(pos, total.map_or(0., |d| (pos as f32 / d).min(0.999)), t) {
                    return Ok(false);
                }
            }
            // Account for silence in the source clock and in resumable progress.
            if pos < stop {
                pos = stop;
                if !callback(
                    pos,
                    total.map_or(0., |d| (pos as f32 / d).min(0.999)),
                    Transcript {
                        model,
                        ..Default::default()
                    },
                ) {
                    return Ok(false);
                }
            }
            pcm.drain(..consumed);
        }

        Ok(true)
    })();
    drop(pipe);
    if !matches!(result, Ok(true)) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    ensure!(
        !result? || status.success(),
        "Не удалось прочитать звук. Проверьте аудиодорожку и целостность файла"
    );
    ensure!(decoded || offset_ms > 0, "Нет звуковой дорожки");
    Ok(())
}
#[test]
fn split_at_pause() {
    let mut samples = vec![0.2; BLOCK];
    samples[22 * RATE..23 * RATE].fill(0.);
    assert!((22 * RATE..23 * RATE).contains(&boundary(&samples)));
    assert_eq!(boundary(&samples[..100]), 100);
}

#[test]
#[ignore = "Requires GAVRIK_TEST_MEDIA with separated speech and GigaAM"]
fn resume_between_utterances() -> Result<()> {
    let path = std::path::PathBuf::from(std::env::var_os("GAVRIK_TEST_MEDIA").unwrap());
    set_vad(true);
    set_device("cpu");
    let mut reference = vec![];
    run(&path, 3, "auto", 0, |_, _, chunk| {
        if !chunk.text.is_empty() {
            reference.push(chunk.text);
        }
        true
    })?;
    assert!(reference.len() >= 2);
    let mut checkpoint = 0;
    let mut resumed = vec![];
    run(&path, 3, "auto", 0, |next, _, chunk| {
        if chunk.text.is_empty() {
            return true;
        }
        checkpoint = next;
        resumed.push(chunk.text);
        false
    })?;
    assert!(checkpoint > 0);
    run(&path, 3, "auto", checkpoint, |_, _, chunk| {
        assert!(chunk.segments.iter().all(|s| s.start_ms >= checkpoint));
        if !chunk.text.is_empty() {
            resumed.push(chunk.text)
        }
        true
    })?;
    let words = |v: Vec<String>| {
        v.join(" ")
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    assert_eq!(words(reference), words(resumed));
    Ok(())
}

#[cfg(test)]
thread_local! {
    static FAIL_GPU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[test]
#[ignore = "Requires a GPU, GigaAM and mixed GAVRIK_TEST_MEDIA"]
fn gpu_failure_after_checkpoint() -> Result<()> {
    let path = std::path::PathBuf::from(std::env::var_os("GAVRIK_TEST_MEDIA").unwrap());
    set_vad(true);
    set_device("auto");
    let mut text = Vec::new();
    let mut failed = false;
    let mut last = 0;
    run(&path, 3, "auto", 0, |next, _, chunk| {
        assert!(next > last);
        last = next;
        if !chunk.text.is_empty() {
            text.push(chunk.text);
            if !failed {
                FAIL_GPU.set(true);
                failed = true;
            }
        }
        true
    })?;
    assert!(device_status().contains("Переход на CPU"));
    set_device("cpu");
    let mut reference = Vec::new();
    run(&path, 3, "auto", 0, |_, _, chunk| {
        if !chunk.text.is_empty() {
            reference.push(chunk.text);
        }
        true
    })?;
    assert!(reference.len() >= 2);
    assert_eq!(text, reference);
    Ok(())
}
