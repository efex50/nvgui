//! Ekran kartını pencereden önce açar. Sürücüyü yüklemek ve aygıtı kurmak açılışın en uzun
//! işidir ve pencereye bağlı değildir; süreç başlar başlamaz ayrı thread'de yürür.

use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Instant;

use nvgui_core::drivers;

use crate::device::GpuContext;
use crate::quad::GpuPipelines;

/// Pencerelerin hemen hepsinde seçilen format; farklı çıkarsa pipeline'lar yeniden kurulur.
pub(crate) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub(crate) struct Ready {
    pub(crate) instance: wgpu::Instance,
    pub(crate) ctx: GpuContext,
    pub(crate) pipelines: GpuPipelines,
}

static PRELOADED: Mutex<Option<JoinHandle<Option<Ready>>>> = Mutex::new(None);

/// Vulkan'ı takılı kartların sürücüleriyle sınırlar.
///
/// # Safety
/// Ortamı değiştirir: başka thread başlamadan, `main`in başında çağrılmalıdır.
pub unsafe fn limit_drivers() {
    if let Some(files) = drivers::choose() {
        // SAFETY: çağıran, süreçte tek thread olduğunu garanti eder.
        unsafe { std::env::set_var(drivers::ENV, files) };
        drivers::mark_limited();
    }
}

/// Ekran kartını arka planda açmaya başlar; sonucu ilk pencere kullanır.
pub fn preload_gpu() {
    if std::env::var_os("WGPU_BACKEND").is_some() {
        return;
    }
    let mut slot = PRELOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_none() {
        *slot = std::thread::Builder::new()
            .name("nvgui-gpu-init".to_owned())
            .spawn(open)
            .ok();
    }
}

pub(crate) fn take() -> Option<Ready> {
    PRELOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()?
        .join()
        .ok()?
}

fn open() -> Option<Ready> {
    let start = Instant::now();
    keep_drivers_loaded();
    let loaded = start.elapsed();
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let ctx = GpuContext::headless_on(&instance, FORMAT)
        .inspect_err(|err| tracing::debug!(%err, "GPU önceden açılamadı"))
        .ok()?;
    let opened = start.elapsed();
    let pipelines = GpuPipelines::new(&ctx.device, ctx.format);
    tracing::info!(surucu = ?loaded, aygit = ?opened, hepsi = ?start.elapsed(), "GPU önceden açıldı");
    Some(Ready {
        instance,
        ctx,
        pipelines,
    })
}

/// Vulkan yükleyicisi uzantıları sorarken sürücüyü açıp kapatır, sonra yeniden açar. Bir kopya
/// açık tutulunca ikinci yükleme bedavaya gelir.
fn keep_drivers_loaded() {
    let Ok(files) = std::env::var(drivers::ENV) else {
        return;
    };
    for file in files.split(':') {
        let Some(library) = std::fs::read_to_string(file)
            .ok()
            .and_then(|json| library_path(&json))
        else {
            continue;
        };
        // SAFETY: yükleyicinin birazdan açacağı sürücünün aynısı; hiç kapatılmaz ve ondan
        // sembol alınmaz.
        if let Ok(lib) = unsafe { libloading::Library::new(&library) } {
            std::mem::forget(lib);
        }
    }
}

fn library_path(json: &str) -> Option<String> {
    let (_, rest) = json.split_once("\"library_path\"")?;
    let (_, rest) = rest.split_once('"')?;
    let (path, _) = rest.split_once('"')?;
    // Göreli yol JSON'un klasörüne göredir; onu yükleyiciye bırak.
    let plain = !path.contains('\\') && (path.starts_with('/') || !path.contains('/'));
    (plain && !path.is_empty()).then(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::library_path;

    #[test]
    fn reads_library_path_from_manifest() {
        let json = |p: &str| {
            format!("{{\"ICD\": {{\n \"api_version\": \"1.4\", \"library_path\" : \"{p}\" }}}}")
        };
        assert_eq!(
            library_path(&json("/usr/lib64/libvulkan_radeon.so")).as_deref(),
            Some("/usr/lib64/libvulkan_radeon.so")
        );
        assert_eq!(
            library_path(&json("libGLX_nvidia.so.0")).as_deref(),
            Some("libGLX_nvidia.so.0")
        );
        assert_eq!(library_path(&json("../lib/x.so")), None);
        assert_eq!(library_path("{}"), None);
    }
}
