use super::{BLOCK, RATE, boundary};
use anyhow::{Context, Result};
use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
use transcribe_cpp::{VadOptions, VadSession, VadSessionOptions};

static ENABLED: AtomicBool = AtomicBool::new(true);
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn open() -> Result<Option<VadSession>> {
    if !ENABLED.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let file = "silero-vad-v6.2-F32.gguf";
    let mut path = crate::root().join("Bin").join(file);
    if cfg!(target_os = "macos") && !path.is_file() {
        path = std::env::current_exe()?.with_file_name(file);
    }
    if cfg!(debug_assertions) && !path.is_file() {
        path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join(file);
    }
    let (model, _) = crate::devices::load(&path, "cpu").context(
        "Не удалось открыть Silero VAD. Восстановите файлы приложения или отключите VAD в настройках.",
    )?;
    let options = VadSessionOptions {
        n_threads: 1,
        ..Default::default()
    };
    Ok(Some(model.vad_session_with(&options)?))
}

pub fn plan(vad: &mut VadSession, pcm: &[f32]) -> Result<(usize, Vec<Range<usize>>)> {
    if pcm.iter().all(|v| v.abs() < 0.00001) {
        return Ok((pcm.len(), vec![]));
    }
    let options = VadOptions {
        threshold: 0.4,
        min_speech_ms: 100,
        min_silence_ms: 300,
        speech_pad_ms: 0,
        ..Default::default()
    };
    let result = vad
        .run(pcm, &options)
        .map_err(|_| anyhow::anyhow!("Ошибка определения речи Silero VAD"))?;
    let speech = result
        .segments
        .iter()
        .map(|s| s.start_sample.max(0) as usize..(s.end_sample.max(0) as usize).min(pcm.len()))
        .collect::<Vec<_>>();
    Ok(group(pcm, &speech))
}

// Leave the unfinished utterance in the PCM buffer. Each committed range is
// half-open and aligned to a millisecond so an FFmpeg seek can resume it.
fn group(pcm: &[f32], speech: &[Range<usize>]) -> (usize, Vec<Range<usize>>) {
    const PAD: usize = RATE / 5;
    let mut stop = pcm.len();
    if pcm.len() == BLOCK {
        stop = BLOCK - RATE / 2;
        if let Some(last) = speech.last().filter(|s| s.end + PAD > stop) {
            stop = if last.start >= RATE * 4 {
                last.start - PAD
            } else {
                boundary(pcm)
            };
        }
        stop -= stop % 16;
    }
    let mut ranges: Vec<Range<usize>> = vec![];
    for part in speech {
        if part.start >= stop || part.end <= part.start {
            continue;
        }
        let left = part.start.saturating_sub(PAD) / 16 * 16;
        let right = (part.end + PAD).next_multiple_of(16).min(stop);
        if let Some(prev) = ranges.last_mut() {
            // Keep very short utterances with the next phrase for ASR context.
            let max_gap = if prev.len() < 2 * RATE {
                RATE
            } else {
                RATE / 4
            };
            if left <= prev.end + max_gap {
                prev.end = prev.end.max(right);
                continue;
            }
        }
        ranges.push(left..right);
    }
    (stop, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_absolute_gaps_and_defers_trailing_speech() {
        let pcm = vec![0.; BLOCK];
        let (n, r) = group(
            &pcm,
            &[RATE..2 * RATE, 7 * RATE..8 * RATE, 25 * RATE..BLOCK],
        );
        assert_eq!(n, 25 * RATE - RATE / 5);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].start, 7 * RATE - RATE / 5);
        assert!(r[0].end < r[1].start);
    }
    #[test]
    fn nearby_segments_merge_without_overlap() {
        let (n, r) = group(&vec![0.; RATE * 3], &[0..RATE, RATE + 800..2 * RATE]);
        assert_eq!(n, RATE * 3);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0], 0..2 * RATE + RATE / 5);
    }
    #[test]
    fn silence_advances_and_continuous_voice_is_bounded() {
        let pcm = vec![0.2; BLOCK];
        let (n, r) = group(&pcm, &[]);
        assert!(n > 0 && n <= BLOCK && r.is_empty());
        let (n, r) = group(&pcm, std::slice::from_ref(&(0..BLOCK)));
        assert_eq!(n, BLOCK);
        assert_eq!(r[0], 0..BLOCK);
    }
}
