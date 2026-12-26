//! DMA-BUF içe aktarma: istemcinin GPU görüntüsü önbellek texture'ına GPU'da kopyalanır.
//!
//! Yalnızca Vulkan'da ve tek düzlemli biçimlerde çalışır. Kopya bitince tampon hemen geri
//! verilir; istemci ölse de son kare bizde kalır.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use ash::vk;
use nvgui_core::frame::{BufferLease, DRM_FORMATS, DmabufImage, DmabufSupport};
use wgpu::hal::{self, CommandEncoder as _, QueueFamily, QueueFamilyOwnershipTransfer};
use wgpu::wgt::TextureUses;

use crate::GpuError;
use crate::upload::{validate_geometry, wgpu_format};

type Vulkan = hal::api::Vulkan;

/// GENERAL yerleşimi: DMA-BUF'lar Vulkan dışındayken bu durumda sayılır.
const FOREIGN_USE: TextureUses = TextureUses::STORAGE_READ_WRITE;

pub(crate) fn query_support(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    max_dim: u32,
) -> Option<DmabufSupport> {
    // SAFETY: tutamaçlar yalnızca bu işlevde ve salt okunur sorgular için kullanılır.
    let (render_node, formats) = unsafe {
        let hal_device = device.as_hal::<Vulkan>()?;
        let enabled = hal_device.enabled_device_extensions();
        let needed = [
            ash::khr::external_memory_fd::NAME,
            ash::ext::external_memory_dma_buf::NAME,
            ash::ext::image_drm_format_modifier::NAME,
        ];
        if !needed.iter().all(|n| enabled.contains(n)) {
            return None;
        }
        let hal_adapter = adapter.as_hal::<Vulkan>()?;
        let physical = hal_adapter.raw_physical_device();
        let instance = hal_adapter.shared_instance().raw_instance();

        let has_drm = instance
            .enumerate_device_extension_properties(physical)
            .ok()?
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::physical_device_drm::NAME));
        if !has_drm {
            return None;
        }
        let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
        let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut drm);
        instance.get_physical_device_properties2(physical, &mut props);
        if drm.has_render == vk::FALSE {
            return None;
        }
        let render_node = rustix::fs::makedev(
            u32::try_from(drm.render_major).ok()?,
            u32::try_from(drm.render_minor).ok()?,
        );

        let mut formats = Vec::new();
        for (code, pixel, _) in DRM_FORMATS {
            let vk_format = match wgpu_format(pixel) {
                wgpu::TextureFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
                _ => vk::Format::R8G8B8A8_UNORM,
            };
            formats.extend(
                single_plane_modifiers(instance, physical, vk_format)
                    .into_iter()
                    .map(|m| (code, m)),
            );
        }
        (render_node, formats)
    };
    if formats.is_empty() {
        return None;
    }
    let device = device.clone();
    Some(DmabufSupport {
        device: render_node,
        formats,
        can_import: Arc::new(move |image| match import(&device, image, max_dim) {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!(error = %err, "DMA-BUF içe aktarılamadı");
                false
            }
        }),
    })
}

/// # Safety
/// `physical` bu `instance`'a ait olmalıdır.
unsafe fn single_plane_modifiers(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    format: vk::Format,
) -> Vec<u64> {
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: ilk çağrı yalnızca sayıyı yazar.
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut props) };
    let count = list.drm_format_modifier_count as usize;
    let mut entries = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut entries);
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    // SAFETY: `entries` sürücünün bildirdiği sayı kadar yer tutar.
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut props) };
    entries
        .iter()
        .filter(|p| {
            p.drm_format_modifier_plane_count == 1
                && p.drm_format_modifier_tiling_features
                    .contains(vk::FormatFeatureFlags::TRANSFER_SRC)
        })
        .map(|p| p.drm_format_modifier)
        .collect()
}

fn import(
    device: &wgpu::Device,
    image: &DmabufImage,
    max_dim: u32,
) -> Result<wgpu::Texture, GpuError> {
    let bad = |what: &str| GpuError::InvalidLayout(format!("DMA-BUF: {what}"));
    let needed = validate_geometry(image.layout, max_dim)?
        .checked_add(u64::from(image.offset))
        .ok_or_else(|| bad("ofset taştı"))?;
    // Sürücü istemcinin verdiği yerleşime güvenir; tamponun yettiğini burada doğrula.
    let len = rustix::fs::seek(&*image.fd, rustix::fs::SeekFrom::End(0))
        .map_err(|e| bad(&format!("boyut okunamadı: {e}")))?;
    if len < needed {
        return Err(bad(&format!("bellek kısa: {len} < {needed}")));
    }
    let fd = image
        .fd
        .try_clone()
        .map_err(|e| bad(&format!("fd kopyalanamadı: {e}")))?;

    let size = wgpu::Extent3d {
        width: image.layout.width,
        height: image.layout.height,
        depth_or_array_layers: 1,
    };
    let format = wgpu_format(image.layout.format);
    // SAFETY: fd'nin sahibi biziz, yerleşim yukarıda doğrulandı ve iki tanım aynı görüntüyü
    // anlatır. İçerik, tampon commit edildiği için geçerlidir (`cleared = true`).
    unsafe {
        let hal_device = device
            .as_hal::<Vulkan>()
            .ok_or_else(|| bad("Vulkan aygıtı yok"))?;
        let texture = hal_device
            .texture_from_dmabuf_fd(
                fd,
                &hal::TextureDescriptor {
                    label: Some("nvgui dmabuf"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: TextureUses::COPY_SRC,
                    memory_flags: hal::MemoryFlags::empty(),
                    texture_binding_view_dimension: None,
                    view_formats: Vec::new(),
                },
                image.modifier,
                u64::from(image.layout.stride),
                u64::from(image.offset),
            )
            .map_err(|e| bad(&e.to_string()))?;
        drop(hal_device);
        Ok(device.create_texture_from_hal::<Vulkan>(
            texture,
            &wgpu::TextureDescriptor {
                label: Some("nvgui dmabuf"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            // Sahiplik `ownership_barrier` ile alındıktan sonraki durum.
            TextureUses::COPY_SRC,
            true,
        ))
    }
}

/// Görüntüyü Vulkan dışından alan (`acquire`) ya da geri veren komut tamponu.
fn ownership_barrier(
    device: &wgpu::Device,
    texture: &wgpu::Texture,
    acquire: bool,
) -> wgpu::CommandBuffer {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("nvgui dmabuf sahiplik"),
    });
    // SAFETY: kodlayıcıya yalnızca tek bir bariyer yazılır ve wgpu'nun izlediği durum
    // (COPY_SRC) kopya sırasında gerçek yerleşimle aynıdır.
    unsafe {
        let Some(hal_texture) = texture.as_hal::<Vulkan>() else {
            return encoder.finish();
        };
        let family = device
            .as_hal::<Vulkan>()
            .map_or(0, |d| d.queue_family_index());
        let ours = QueueFamily::Explicit(family);
        let (src, dst, from, to) = if acquire {
            (
                QueueFamily::External,
                ours,
                FOREIGN_USE,
                TextureUses::COPY_SRC,
            )
        } else {
            (
                ours,
                QueueFamily::External,
                TextureUses::COPY_SRC,
                FOREIGN_USE,
            )
        };
        encoder.as_hal_mut::<Vulkan, _, _>(|raw| {
            if let Some(raw) = raw {
                raw.transition_textures(std::iter::once(hal::TextureBarrier {
                    texture: &*hal_texture,
                    range: wgpu::ImageSubresourceRange::default(),
                    usage: hal::StateTransition { from, to },
                    queue_family_ownership_transfer: Some(QueueFamilyOwnershipTransfer {
                        src,
                        dst,
                    }),
                }));
            }
        });
    }
    encoder.finish()
}

/// Kareyi `target`'a kopyalar; `lease` GPU işi bitince düşer.
pub(crate) fn copy_into(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fences: &mut FenceThread,
    image: &DmabufImage,
    lease: BufferLease,
    target: &wgpu::Texture,
    max_dim: u32,
) -> Result<(), GpuError> {
    let source = import(device, image, max_dim)?;
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("nvgui dmabuf kopya"),
    });
    encoder.copy_texture_to_texture(
        source.as_image_copy(),
        target.as_image_copy(),
        source.size(),
    );
    queue.submit([
        ownership_barrier(device, &source, true),
        encoder.finish(),
        ownership_barrier(device, &source, false),
    ]);
    let (done_tx, done_rx) = mpsc::channel();
    queue.on_submitted_work_done(move || {
        drop(lease);
        let _ = done_tx.send(());
    });
    fences.watch(device, done_rx);
    Ok(())
}

/// GPU işi bitince geri çağrıların yeni bir kare beklemeden çalışmasını sağlar.
/// Bekleyen iş yokken uyur.
#[derive(Default)]
pub(crate) struct FenceThread {
    tx: Option<mpsc::Sender<mpsc::Receiver<()>>>,
}

impl FenceThread {
    fn watch(&mut self, device: &wgpu::Device, done: mpsc::Receiver<()>) {
        let tx = self.tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<mpsc::Receiver<()>>();
            let device = device.clone();
            let spawned = std::thread::Builder::new()
                .name("nvgui-gpu-fence".to_owned())
                .spawn(move || {
                    for done in rx {
                        loop {
                            // Aygıt kaybolursa geri çağrı düşer ve kanal kapanır.
                            if device.poll(wgpu::PollType::Poll).is_err() {
                                break;
                            }
                            match done.recv_timeout(Duration::from_millis(1)) {
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                                _ => break,
                            }
                        }
                    }
                });
            if let Err(err) = spawned {
                tracing::error!(error = %err, "GPU bekleme thread'i başlatılamadı");
            }
            tx
        });
        let _ = tx.send(done);
    }
}
