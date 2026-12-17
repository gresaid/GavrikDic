use anyhow::{Context, Result, ensure};
use std::{path::Path, sync::OnceLock};
use transcribe_cpp::{Backend, Device, DeviceType, Model, ModelOptions};

static REGISTRY: OnceLock<Result<Vec<Device>, String>> = OnceLock::new();

pub fn init() -> Result<()> {
    registry().map(|_| ())
}

fn registry() -> Result<&'static [Device]> {
    let result = REGISTRY.get_or_init(enumerate);
    result
        .as_deref()
        .map_err(|message| anyhow::anyhow!("{message}"))
}

fn enumerate() -> Result<Vec<Device>, String> {
    #[cfg(all(windows, feature = "dynamic-backends"))]
    transcribe_cpp::init_backends(crate::accelerator::directory()).map_err(|_| {
        "Не удалось подключить модули. Распакуйте полный архив приложения.".to_owned()
    })?;
    let mut devices = transcribe_cpp::devices();
    if !devices.iter().any(|d| d.device_type == DeviceType::Cpu) {
        return Err("Модуль CPU недоступен. Проверьте комплектность приложения.".into());
    }
    #[cfg(all(windows, feature = "dynamic-backends"))]
    if devices.iter().any(|d| d.kind == "cuda") {
        let supported = crate::accelerator::compatible_devices();
        devices.retain(|d| {
            d.kind != "cuda"
                || d.device_uuid
                    .as_ref()
                    .is_some_and(|id| supported.contains(id))
        });
    }
    devices.sort_by_key(|d| (priority(&d.kind), std::cmp::Reverse(d.memory_total)));
    Ok(devices)
}

fn priority(kind: &str) -> u8 {
    match kind {
        "cuda" | "metal" => 0,
        "vulkan" => 1,
        _ => 2,
    }
}

fn is_gpu(d: &Device) -> bool {
    matches!(d.device_type, DeviceType::Gpu | DeviceType::Igpu)
}

fn gpu_key(kind: &str, uuid: Option<&str>, id: Option<&str>, description: &str) -> String {
    let identity = uuid
        .filter(|s| !s.is_empty())
        .or_else(|| id.filter(|s| !s.is_empty()))
        .unwrap_or(description);
    format!("{kind}:{identity}")
}

fn key(d: &Device) -> String {
    gpu_key(
        &d.kind,
        d.device_uuid.as_deref(),
        d.device_id.as_deref(),
        &d.description,
    )
}

fn label(d: &Device) -> String {
    let backend = match d.kind.as_str() {
        "metal" => "Metal".to_owned(),
        "vulkan" => "Vulkan".to_owned(),
        other => other.to_uppercase(),
    };
    let name = if d.description.trim().is_empty() {
        &d.name
    } else {
        &d.description
    };
    let name = name.trim();
    if backend.eq_ignore_ascii_case(name) {
        backend
    } else {
        format!("{backend} — {name}")
    }
}

pub fn choices() -> Vec<(String, String)> {
    let mut list = vec![("auto".into(), "Автоматически".into())];
    if let Ok(devices) = registry() {
        for d in devices {
            if d.device_type == DeviceType::Cpu {
                list.push(("cpu".into(), label(d)));
            } else if is_gpu(d)
                && devices
                    .iter()
                    .filter(|other| is_gpu(other) && key(other) == key(d))
                    .count()
                    == 1
            {
                list.push((key(d), label(d)));
            }
        }
    }
    list
}

fn open(file: &Path, gpu: Option<&Device>) -> Result<(Model, String)> {
    let options = ModelOptions {
        backend: if gpu.is_some() {
            Backend::Auto
        } else {
            Backend::Cpu
        },
        device: gpu.cloned(),
        ..Default::default()
    };
    let model = Model::load_with(file, &options)?;
    let actual = model.device()?;
    let matched = match gpu {
        Some(d) => is_gpu(&actual) && actual.name == d.name && key(&actual) == key(d),
        None => actual.device_type == DeviceType::Cpu,
    };
    ensure!(matched, "Движок не смог выбрать запрошенное устройство");
    Ok((model, label(&actual)))
}

pub fn load(file: &Path, requested: &str) -> Result<(Model, String)> {
    let devices = registry()?;
    let mut gpus = devices.iter().filter(|d| is_gpu(d));
    match requested {
        "cpu" => open(file, None).context("Ошибка загрузки модели на CPU"),
        "auto" => {
            let mut failed = Vec::new();
            for d in gpus {
                match open(file, Some(d)) {
                    Ok(loaded) => return Ok(loaded),
                    Err(_) => failed.push(label(d)),
                }
            }
            let (model, mut name) = open(file, None).context("Ошибка загрузки модели на CPU")?;
            if !failed.is_empty() {
                name.push_str(&format!(
                    " · Не удалось загрузить модель на {}",
                    failed.join(", ")
                ));
            }
            Ok((model, name))
        }
        _ => {
            let mut matches = gpus.by_ref().filter(|d| key(d) == requested);
            let d = matches.next().context(
                "Выбранное устройство недоступно. Выберите другое устройство в настройках.",
            )?;
            ensure!(
                matches.next().is_none(),
                "Устройство определяется неоднозначно. Выберите другое устройство."
            );
            open(file, Some(d)).with_context(|| {
                format!(
                    "Не удалось загрузить модель на {}. Выберите другое устройство.",
                    label(d)
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_id_overrides_label_and_bus() {
        assert_eq!(
            gpu_key("cuda", Some("uuid"), Some("pci"), "old"),
            gpu_key("cuda", Some("uuid"), None, "new")
        );
        assert_ne!(
            gpu_key("cuda", Some("uuid"), None, ""),
            gpu_key("vulkan", Some("uuid"), None, "")
        );
    }
    #[test]
    fn falls_back_to_bus_then_description() {
        assert_eq!(gpu_key("cuda", Some(""), Some("pci"), "GPU"), "cuda:pci");
        assert_eq!(gpu_key("metal", None, None, "Apple M1"), "metal:Apple M1");
    }
    #[test]
    fn native_gpu_precedes_vulkan() {
        assert!(priority("cuda") < priority("vulkan"));
        assert!(priority("metal") < priority("vulkan"));
    }
}
