use crate::{Segment, Transcript, model_dir, models::MODELS, root};
use anyhow::{Context, Result, ensure};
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
const RATE: usize = 16000;
const BLOCK: usize = RATE * 28;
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
    let net = Model::load(file).context("Ошибка загрузки модели")?;
    let caps = net.capabilities()?;
    let mut session = net.session()?;
    let opts = RunOptions {
        language: (language != "auto").then(|| language.to_owned()),
        timestamps: caps.max_timestamp_kind,
        ..Default::default()
    };
    let total = duration(path);
    let mut child = tool("ffmpeg")
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-nostdin",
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
            let n = boundary(&pcm);
            let output = session.run(&pcm[..n], &opts)?;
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
            pos += (n as u64 * 1000) / RATE as u64;
            let t = Transcript {
                model,
                text: output.text.trim().into(),
                segments,
            };
            if !callback(pos, total.map_or(0., |d| (pos as f32 / d).min(0.999)), t) {
                return Ok(false);
            }
            pcm.drain(..n);
        }
        ensure!(pos > 0, "Нет звуковой дорожки");
        Ok(true)
    })();
    drop(pipe);
    if !matches!(result, Ok(true)) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    ensure!(
        !result? || status.success(),
        "FFmpeg не смог прочитать аудиодорожку"
    );
    Ok(())
}
#[test]
fn split_at_pause() {
    let mut samples = vec![0.2; BLOCK];
    samples[22 * RATE..23 * RATE].fill(0.);
    assert!((22 * RATE..23 * RATE).contains(&boundary(&samples)));
    assert_eq!(boundary(&samples[..100]), 100);
}
