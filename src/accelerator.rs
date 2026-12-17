use crate::root;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const FILES: [&str; 4] = [
    "ggml-cuda.dll",
    "cublas64_13.dll",
    "cublasLt64_13.dll",
    "cudart64_13.dll",
];
fn destination() -> PathBuf {
    root().join("Data/Runtime/CUDA")
}
fn cpu_dir() -> PathBuf {
    let packaged = root().join("Bin/Backends");
    if packaged.is_dir() { packaged } else { root() }
}
pub fn directory() -> PathBuf {
    use std::os::windows::ffi::OsStrExt;
    let dir = destination();
    if !dir.is_dir() {
        return cpu_dir();
    }
    if verify_runtime(&dir).is_err() {
        crate::diagnostic("CUDA_INVALID");
        return cpu_dir();
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(flags: u32) -> i32;
        fn AddDllDirectory(path: *const u16) -> *mut std::ffi::c_void;
    }
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // Before starting workers, allow the executable directory, System32 and the
    // installed runtime only. The cookie stays valid for the process lifetime.
    unsafe {
        if SetDefaultDllDirectories(0x1000) == 0 || AddDllDirectory(path.as_ptr()).is_null() {
            return cpu_dir();
        }
    }
    dir
}

fn hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn manifest() -> Result<std::collections::BTreeMap<String, String>> {
    Ok(serde_json::from_slice(
        &fs::read(root().join("Bin/cuda.json")).context("Нет списка контрольных сумм CUDA")?,
    )?)
}

fn verify_runtime(dir: &Path) -> Result<()> {
    let expected = manifest()?;
    for name in FILES {
        let reference = expected
            .get(name)
            .context("Неполный список контрольных сумм")?;
        ensure!(
            hash(&dir.join(name))?.eq_ignore_ascii_case(reference),
            "Контрольная сумма {name} не совпадает"
        );
    }
    ensure!(
        dir.join("ggml-cpu-x64.dll").is_file(),
        "Базовый модуль CPU отсутствует"
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let file = name.to_str().context("Некорректное имя")?;
        ensure!(entry.file_type()?.is_file(), "Недопустимый файл");
        if FILES.contains(&file) {
            continue;
        }
        ensure!(
            file.starts_with("ggml-cpu-")
                && file.ends_with(".dll")
                && hash(&entry.path())? == hash(&cpu_dir().join(file))?,
            "Лишний или устаревший модуль"
        );
    }
    Ok(())
}

pub fn package_bytes() -> Option<u64> {
    static SIZE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| manifest().ok()?.get("bytes")?.parse().ok())
}

pub fn install(source: &Path) -> Result<()> {
    let dest = destination();
    ensure!(
        !dest.exists(),
        "Пакет уже установлен. Перезапустите приложение."
    );
    let size = package_bytes().context("Нет описания пакета CUDA")?;
    ensure!(
        fs2::available_space(&root())? >= size + 16_000_000,
        "Недостаточно свободного места для CUDA"
    );
    let stage = dest.with_file_name(format!("CUDA-{}.tmp", std::process::id()));
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::create_dir(&stage)?;
    let result = (|| -> Result<()> {
        for name in FILES {
            let file = stage.join(name);
            fs::copy(source.join(name), &file)
                .with_context(|| format!("Не удалось скопировать {name}"))?;
        }
        for item in fs::read_dir(cpu_dir())? {
            let item = item?;
            let name = item.file_name();
            let n = name.to_string_lossy();
            if n.starts_with("ggml-cpu-") && n.ends_with(".dll") {
                fs::copy(item.path(), stage.join(&name))?;
            }
        }
        ensure!(
            stage.join("ggml-cpu-x64.dll").is_file(),
            "Базовый модуль CPU отсутствует"
        );
        verify_runtime(&stage)?;
        fs::rename(&stage, &dest)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

// Only expose CUDA devices covered by this package's compiled architectures.
pub fn compatible_devices() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    let Ok(config) = manifest() else {
        return vec![];
    };
    let Some(targets) = config.get("architectures") else {
        return vec![];
    };
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return vec![];
    };
    let Ok(output) =
        std::process::Command::new(PathBuf::from(windows).join("System32/nvidia-smi.exe"))
            .args(["--query-gpu=uuid,compute_cap", "--format=csv,noheader"])
            .creation_flags(0x08000000)
            .output()
    else {
        return vec![];
    };
    matching_ids(&String::from_utf8_lossy(&output.stdout), targets)
}
fn matching_ids(output: &str, targets: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|row| {
            let (id, cap) = row.split_once(',')?;
            let arch = cap.trim().replace('.', "");
            targets
                .split(';')
                .any(|target| target == arch)
                .then(|| id.trim().trim_start_matches("GPU-").to_ascii_lowercase())
        })
        .collect()
}

#[test]
fn exclude_older_cards_from_single_arch_package() {
    let rows = "GPU-ABC, 8.9\nGPU-DEF, 7.5";
    assert_eq!(matching_ids(rows, "89"), vec!["abc"]);
    assert_eq!(matching_ids(rows, "75;89"), vec!["abc", "def"]);
}
