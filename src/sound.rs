pub fn play() {
    let _ = std::thread::Builder::new()
        .name("completion-sound".into())
        .spawn(|| {
            if !play_once() {
                crate::diagnostic("SOUND_FAILED");
            }
        });
}

#[cfg(windows)]
fn play_once() -> bool {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(sound: *const u8, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    const MEMORY_NO_DEFAULT: u32 = 0x0004 | 0x0002;
    let wave = chime();
    // Synchronous playback on this thread keeps the entire RIFF buffer alive.
    unsafe { PlaySoundW(wave.as_ptr(), std::ptr::null_mut(), MEMORY_NO_DEFAULT) != 0 }
}

#[cfg(any(windows, target_os = "macos", test))]
fn chime() -> Vec<u8> {
    const RATE: u32 = 24000;
    const SAMPLES: u32 = RATE * 160 / 1000;
    let mut wav = Vec::with_capacity(44 + 2 * SAMPLES as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + 2 * SAMPLES).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((2 * RATE).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((2 * SAMPLES).to_le_bytes());
    let gain = 10_f32.powf(15.0 / 20.0);
    // Limit the envelope before synthesis so both tones keep their shape.
    let ceiling = 0.98 * i16::MAX as f32 / 1.3;
    for i in 0..SAMPLES {
        let t = i as f32 / RATE as f32;
        let phase = std::f32::consts::TAU * 880.0 * t;
        let envelope = (t / 0.006).min(1.) * (1. - i as f32 / (SAMPLES - 1) as f32).powi(2);
        let level = 12800. * envelope * gain;
        let amplitude = ceiling * (level / ceiling).tanh();
        let value = amplitude * (phase.sin() + 0.3 * (phase * 1.5).sin());
        wav.extend((value as i16).to_le_bytes());
    }
    wav
}

#[cfg(target_os = "macos")]
fn play_once() -> bool {
    use std::io::Write;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = crate::root()
        .join("Data/Temp")
        .join(format!("chime-{}-{id}.wav", std::process::id()));
    let Ok(mut file) = std::fs::File::create_new(&path) else {
        return false;
    };
    let written = file.write_all(&chime()).is_ok();
    drop(file);
    let played = written
        && std::process::Command::new("/usr/bin/afplay")
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(path);
    played
}
#[cfg(not(any(windows, target_os = "macos")))]
fn play_once() -> bool {
    false
}

#[test]
fn short_pcm_has_silent_edges() {
    let w = chime();
    assert_eq!(w.len(), 44 + 3840 * 2);
    assert_eq!(&w[44..46], &[0, 0]);
    assert_eq!(&w[w.len() - 2..], &[0, 0]);
    let peak = w[44..]
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
        .max()
        .unwrap();
    assert!((30000..i16::MAX as u16).contains(&peak));
}

#[cfg(windows)]
#[test]
#[ignore = "Plays a short audible signal"]
fn windows_playback() {
    assert!(play_once());
}
