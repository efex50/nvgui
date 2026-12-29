//! wgpu instance/adapter/device/queue ve pencere yüzeyi yönetimi.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use nvgui_core::{frame::DmabufSupport, geometry::Size};

use crate::{GpuError, dmabuf};

/// Renderer font ayarları (`font_px` fiziksel pikseldir).
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub font_family: String,
    pub font_px: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            font_family: "monospace".to_owned(),
            font_px: 16.0,
        }
    }
}

struct ThreadWaker {
    thread: std::thread::Thread,
    notified: AtomicBool,
}

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.notified.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// Dış async runtime olmadan tek bir future'ı `std::task::Wake` ile güvenle tamamlar.
pub(crate) fn block_on<F: Future>(fut: F) -> F::Output {
    let tw = Arc::new(ThreadWaker {
        thread: std::thread::current(),
        notified: AtomicBool::new(false),
    });
    let waker = Waker::from(Arc::clone(&tw));
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        tw.notified.store(false, Ordering::Release);
        if let Poll::Ready(val) = fut.as_mut().poll(&mut cx) {
            return val;
        }
        if !tw.notified.load(Ordering::Acquire) {
            std::thread::park();
        }
    }
}

fn open_adapter(
    target: impl Into<wgpu::SurfaceTarget<'static>>,
    backends: Option<wgpu::Backends>,
) -> Result<(wgpu::Adapter, wgpu::Surface<'static>), GpuError> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    if let Some(backends) = backends {
        desc.backends = backends;
    }
    let instance = wgpu::Instance::new(desc);
    let surface = instance
        .create_surface(target)
        .map_err(|e| GpuError::NoAdapter(e.to_string()))?;
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::None,
        force_fallback_adapter: false,
        compatible_surface: Some(&surface),
        apply_limit_buckets: false,
    }))
    .map_err(|e| GpuError::NoAdapter(e.to_string()))?;
    Ok((adapter, surface))
}

pub(crate) struct GpuContext {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) max_texture_dimension_2d: u32,
    pub(crate) dmabuf: Option<DmabufSupport>,
    pub(crate) lost: Arc<AtomicBool>,
    adapter: wgpu::Adapter,
}

impl GpuContext {
    pub(crate) fn headless(format: wgpu::TextureFormat) -> Result<Self, GpuError> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        Self::headless_on(&instance, format)
    }

    pub(crate) fn headless_on(
        instance: &wgpu::Instance,
        format: wgpu::TextureFormat,
    ) -> Result<Self, GpuError> {
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::None,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|e| GpuError::NoAdapter(e.to_string()))?;

        let view_format = format.remove_srgb_suffix();
        Self::from_adapter(adapter, view_format)
    }

    pub(crate) fn for_window(
        target: impl Into<wgpu::SurfaceTarget<'static>> + Clone,
        size: Size,
    ) -> Result<(Self, WindowSurface), GpuError> {
        // Tüm arka uçları açmak EGL sürücülerini de yükler; Vulkan varsa buna gerek yok.
        let (adapter, surface) = if std::env::var_os("WGPU_BACKEND").is_none() {
            let vulkan = || open_adapter(target.clone(), Some(wgpu::Backends::VULKAN));
            match vulkan().or_else(|err| {
                if nvgui_core::drivers::lift_limit() {
                    tracing::info!(error = %err, "kartın sürücüsü açılamadı, hepsi deneniyor");
                    vulkan()
                } else {
                    Err(err)
                }
            }) {
                Ok(found) => found,
                Err(err) => {
                    tracing::info!(error = %err, "Vulkan açılamadı, diğer arka uçlar deneniyor");
                    open_adapter(target, None)?
                }
            }
        } else {
            open_adapter(target, None)?
        };

        let ctx = Self::from_adapter(adapter, wgpu::TextureFormat::Bgra8Unorm)?;
        Self::finish_window(surface, size, ctx)
    }

    /// Pencereden önce açılmış aygıtı pencereye bağlar; kart bu pencereye çizemiyorsa `None`.
    pub(crate) fn attach_window(
        self,
        instance: &wgpu::Instance,
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        size: Size,
    ) -> Option<(Self, WindowSurface)> {
        let surface = instance.create_surface(target).ok()?;
        if !self.adapter.is_surface_supported(&surface) || self.is_lost() {
            return None;
        }
        Self::finish_window(surface, size, self).ok()
    }

    fn finish_window(
        surface: wgpu::Surface<'static>,
        size: Size,
        mut ctx: Self,
    ) -> Result<(Self, WindowSurface), GpuError> {
        let caps = surface.get_capabilities(&ctx.adapter);
        if caps.formats.is_empty() {
            return Err(GpuError::NoAdapter(
                "yüzey bu adaptörle uyumlu format sunmuyor".to_owned(),
            ));
        }

        // Renk karışımı sRGB uzayında kalsın diye önce Unorm format tercih edilir.
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .unwrap_or(caps.formats[0]);
        let view_format = surface_format.remove_srgb_suffix();
        let view_formats = if view_format != surface_format {
            vec![view_format]
        } else {
            Vec::new()
        };

        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);

        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::AutoVsync) {
            wgpu::PresentMode::AutoVsync
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };

        ctx.format = view_format;

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width,
            height: size.height,
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats,
        };

        let needs_reconfigure = size.width == 0 || size.height == 0;
        if !needs_reconfigure {
            surface.configure(&ctx.device, &config);
        }

        let ws = WindowSurface {
            surface,
            config: Mutex::new(config),
            view_format,
            needs_reconfigure: AtomicBool::new(needs_reconfigure),
        };
        Ok((ctx, ws))
    }

    fn from_adapter(adapter: wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self, GpuError> {
        let info = adapter.get_info();
        tracing::info!(
            adapter = %info.name,
            backend = ?info.backend,
            device_type = ?info.device_type,
            format = ?format,
            "wgpu adaptörü seçildi"
        );

        let limits = adapter.limits();
        let max_texture_dimension_2d = limits.max_texture_dimension_2d;
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("nvgui device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            default_queue: wgpu::QueueDescriptor::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| GpuError::NoAdapter(e.to_string()))?;

        let dmabuf = if std::env::var_os("NVGUI_NO_DMABUF").is_some() {
            None
        } else {
            dmabuf::query_support(&adapter, &device, max_texture_dimension_2d)
        };
        tracing::info!(
            formats = dmabuf.as_ref().map_or(0, |d| d.formats.len()),
            "DMA-BUF desteği"
        );

        let lost = Arc::new(AtomicBool::new(false));
        let lost_flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |reason, message| {
            tracing::warn!(?reason, %message, "GPU aygıtı kayboldu");
            lost_flag.store(true, Ordering::Release);
        });

        Ok(Self {
            device,
            queue,
            format,
            max_texture_dimension_2d,
            dmabuf,
            lost,
            adapter,
        })
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }
}

/// Swapchain'den alınmış tek kare; `view()` her zaman Unorm görünüm döner.
pub struct SurfaceFrame {
    texture: wgpu::SurfaceTexture,
    view: wgpu::TextureView,
}

impl SurfaceFrame {
    fn new(texture: wgpu::SurfaceTexture, view_format: wgpu::TextureFormat) -> Self {
        let view = texture.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(view_format),
            ..Default::default()
        });
        Self { texture, view }
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn texture(&self) -> &wgpu::SurfaceTexture {
        &self.texture
    }

    pub fn present(self, renderer: &crate::WgpuRenderer) {
        renderer.queue().present(self.texture);
    }
}

/// Pencere yüzeyi ve swapchain yapılandırması.
pub struct WindowSurface {
    surface: wgpu::Surface<'static>,
    config: Mutex<wgpu::SurfaceConfiguration>,
    view_format: wgpu::TextureFormat,
    needs_reconfigure: AtomicBool,
}

impl WindowSurface {
    pub fn view_format(&self) -> wgpu::TextureFormat {
        self.view_format
    }

    pub fn resize(&self, renderer: &crate::WgpuRenderer, size: Size) {
        let mut cfg = self
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cfg.width = size.width;
        cfg.height = size.height;
        if size.width == 0 || size.height == 0 || renderer.is_device_lost() {
            self.needs_reconfigure.store(true, Ordering::Release);
            return;
        }
        self.surface.configure(renderer.device(), &cfg);
        self.needs_reconfigure.store(false, Ordering::Release);
    }

    /// Yeni kare alır. `Lost`/`Outdated` durumunda yüzeyi yeniden yapılandırıp `Ok(None)` döner.
    pub fn acquire(
        &self,
        renderer: &crate::WgpuRenderer,
    ) -> Result<Option<SurfaceFrame>, GpuError> {
        if renderer.is_device_lost() {
            return Err(GpuError::DeviceLost);
        }

        let cfg_snapshot = {
            let cfg = self
                .config
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cfg.width == 0 || cfg.height == 0 {
                return Ok(None);
            }
            cfg.clone()
        };

        if self.needs_reconfigure.swap(false, Ordering::AcqRel) {
            self.surface.configure(renderer.device(), &cfg_snapshot);
        }

        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => {
                Ok(Some(SurfaceFrame::new(tex, self.view_format)))
            }
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
                self.needs_reconfigure.store(true, Ordering::Release);
                Ok(Some(SurfaceFrame::new(tex, self.view_format)))
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if renderer.is_device_lost() {
                    return Err(GpuError::DeviceLost);
                }
                self.surface.configure(renderer.device(), &cfg_snapshot);
                Ok(None)
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                Ok(None)
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                if renderer.is_device_lost() {
                    return Err(GpuError::DeviceLost);
                }
                tracing::warn!("surface get_current_texture validation hatası");
                Ok(None)
            }
        }
    }
}
