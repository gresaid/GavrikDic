use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode,
    blocking::Client,
    header::{CONTENT_RANGE, RANGE},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub name: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

// Hugging Face LFS SHA-256 and exact sizes pinned to immutable repository revisions.
impl Model {
    pub fn partial_name(&self) -> String {
        format!("{}.{}.part", self.file, self.sha256)
    }
}

macro_rules! model {
    ($name:literal,$id:literal,$rev:literal,$bytes:literal,$hash:literal) => {
        Model {
            name: $name,
            file: concat!($id, "-Q8_0.gguf"),
            url: concat!(
                "https://huggingface.co/handy-computer/",
                $id,
                "-gguf/resolve/",
                $rev,
                "/",
                $id,
                "-Q8_0.gguf"
            ),
            bytes: $bytes,
            sha256: $hash,
        }
    };
}

pub const MODELS: [Model; 4] = [
    model!(
        "Parakeet Ultra",
        "parakeet-ultra",
        "a1539be1b849ea7463b88343e5277b373d0c4ea9",
        740363168,
        "007a59761e9258779f189df396b50d12b83bb5b79e66df4b955c230d2f2a0a59"
    ),
    model!(
        "Whisper Small",
        "whisper-small",
        "4afdc7942ecf1997f359deae48a63506b062eac4",
        269751136,
        "9b9c8811bbcc82a7766f0fb0925614bdacb0923b2cc630daeac17108b655b860"
    ),
    model!(
        "Whisper Large V3 Turbo",
        "whisper-large-v3-turbo",
        "18ada752005f5fddef499256f9a458d0b37a203a",
        886381728,
        "257aa7ec9121c22c167d5e2c49e3e76b4ba0e6e27ebc13074eba0a80f8190220"
    ),
    model!(
        "GigaAM v4",
        "gigaam-v4-e2e-rnnt",
        "442d9ac7b0e71f6db48ad8021600a51bf48509c8",
        255076352,
        "debd6179b9948beba5c60c0944285e577f732610dd50dee1233884e4b46e3e29"
    ),
];

fn active(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Установка отменена");
    Ok(())
}

pub fn install(
    index: usize,
    dir: &Path,
    source: Option<&Path>,
    cancel: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<()> {
    let model = MODELS.get(index).context("Неизвестная модель")?;
    active(cancel)?;
    fs::create_dir_all(dir)?;
    let dest = dir.join(model.file);
    ensure!(!dest.try_exists()?, "Модель уже установлена");
    let part = dir.join(model.partial_name());
    let mut offset = fs::metadata(&part).map(|m| m.len()).unwrap_or_default();
    if offset > model.bytes {
        offset = 0;
    }
    if let Some(src) = source {
        let mut input = File::open(src)?;
        ensure!(
            input.metadata()?.len() == model.bytes,
            "Размер не совпадает с выбранной моделью Q8_0"
        );
        ensure!(
            fs2::available_space(dir)? >= model.bytes,
            "Недостаточно свободного места"
        );
        let tmp = dir.join(format!("{}.import", model.file));
        let mut output = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let result = transfer(&mut input, &mut output, 0, model.bytes, cancel, &progress);
        drop(output);
        let result = result.and_then(|_| publish(&tmp, &dest, model, cancel));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        return result;
    }
    progress(offset);
    if offset < model.bytes {
        let client = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(3600))
            .build()?;
        while offset < model.bytes {
            active(cancel)?;
            let end = (offset + 16 * 1024 * 1024).min(model.bytes);
            let mut request = client.get(model.url);
            {
                request = request.header(RANGE, format!("bytes={offset}-{}", end - 1));
            }
            let mut response = request
                .send()
                .context("Нет соединения с хранилищем моделей")?;
            let mut limit = end;
            match response.status() {
                StatusCode::OK => {
                    offset = 0;
                    limit = model.bytes;
                }
                StatusCode::PARTIAL_CONTENT => {
                    let expected = format!("bytes {offset}-{}/{}", end - 1, model.bytes);
                    ensure!(
                        response
                            .headers()
                            .get(CONTENT_RANGE)
                            .and_then(|v| v.to_str().ok())
                            == Some(expected.as_str()),
                        "Некорректный диапазон загрузки"
                    );
                }
                status => anyhow::bail!("Ошибка загрузки модели (HTTP {status})"),
            }
            ensure!(
                fs2::available_space(dir)? >= model.bytes - offset,
                "Недостаточно свободного места"
            );
            active(cancel)?;
            let mut output = OpenOptions::new()
                .create(true)
                .write(true)
                .append(offset > 0)
                .truncate(offset == 0)
                .open(&part)?;
            transfer(&mut response, &mut output, offset, limit, cancel, &progress)?;
            offset = limit;
        }
    }
    publish(&part, &dest, model, cancel)
}

fn transfer(
    input: &mut impl Read,
    output: &mut File,
    mut count: u64,
    total: u64,
    cancel: &AtomicBool,
    progress: &impl Fn(u64),
) -> Result<()> {
    let mut buf = vec![0; 256 * 1024];
    loop {
        active(cancel)?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        ensure!(
            count <= total,
            "Получено больше данных, чем указано в каталоге"
        );
        output.write_all(&buf[..n])?;
        progress(count);
    }
    ensure!(
        count == total,
        "Загрузка прервана. Повторите для продолжения"
    );
    output.sync_all()?;
    Ok(())
}

fn publish(tmp: &Path, dest: &Path, model: &Model, cancel: &AtomicBool) -> Result<()> {
    let mut file = File::open(tmp)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        active(cancel)?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    drop(file);
    if format!("{:x}", hash.finalize()) != model.sha256 {
        fs::remove_file(tmp)?;
        anyhow::bail!("Контрольная сумма SHA-256 не совпадает. Проверьте версию модели Q8_0");
    }
    active(cancel)?;
    fs::rename(tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_catalog() {
        for model in MODELS {
            assert!(model.url.ends_with(model.file));
            assert_eq!(model.sha256.len(), 64);
            assert!(model.sha256.bytes().all(|c| c.is_ascii_hexdigit()));
            assert!(!model.url.contains("/main/"));
        }
    }

    #[test]
    fn reject_corrupt_model() {
        let dir = std::env::temp_dir().join(format!("gavrik-model-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("download");
        let dest = dir.join("verified");
        fs::write(&tmp, b"invalid").unwrap();
        assert!(publish(&tmp, &dest, &MODELS[0], &AtomicBool::new(false)).is_err());
        assert!(!tmp.exists() && !dest.exists());
        fs::remove_dir(&dir).unwrap();
    }
}
