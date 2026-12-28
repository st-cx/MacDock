//! GPU path for the genie: the snapshot is uploaded once as a texture and every frame only the 128-row strip
//! mesh (258 vertices) is drawn with D3D11 into a composition swap chain shown by DirectComposition. Nothing
//! is copied through the CPU per frame once the image is resident. The pixel shader
//! computes antialiased coverage in screen space inside a transparent margin, so a
//! second full-size multisample surface and per-frame resolve are unnecessary.
//! The window has no redirection bitmap: DWM composes our swap chain straight from the GPU.

use std::sync::{Arc, Weak};

use crate::genie::Frame;
use tiny_skia::Pixmap;
#[cfg(not(genie_embedded))]
use windows::core::PCSTR;
use windows::core::{s, w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
#[cfg(not(genie_embedded))]
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const FMT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const BACK_BUFFERS: u32 = 2;
const MIB: u64 = 1024 * 1024;
// A QHD frame with a 125% DPI shadow needs about 30 MiB for the swap
// buffers and 19 MiB for one mip chain. Discarding only the latter can
// force another driver allocation before the last submission retires.
// No new allocation is made here. Keep at most this one existing texture
// until the 710 ms cool-down and never retain a 4K swap chain.
const WARM_BYTES: u64 = 50 * MIB;
const MAX_WARM_SWAP: u64 = 32 * MIB;
const UNKNOWN_BUDGET: u64 = 40 * MIB;
const MAX_WARM_IMAGE: u64 = 24 * MIB;
// One CPU-writable transfer pool, separate from the swap and mip-chain
// budget. Never retain a pool per window or keep it through idle.
const MAX_UPLOAD: u64 = 16 * MIB;
type Mesh<'a> = (&'a Arc<Frame>, &'a [(f64, f64, f64)], Look);

fn upload_extent((w, h): (u32, u32)) -> Option<(u32, u32)> {
    if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
        return None;
    }
    // Small images take the direct path. Round only the upload scratch,
    // never the sampled texture, viewport, mesh or snapshot.
    let bytes = u64::from(w) * u64::from(h) * 4;
    if !(MIB..=MAX_UPLOAD).contains(&bytes) {
        return None;
    }
    // Fit nearby client sizes on either side of a toolbar-height change
    // (for example 1400 and 1410 rows) without reallocating.
    let padded = (w.next_multiple_of(128), h.next_multiple_of(256));
    let padded_bytes = u64::from(padded.0) * u64::from(padded.1) * 4;
    // A thin panel or multi-monitor strip must not grow many-fold.
    Some(if padded_bytes <= MAX_UPLOAD.min(bytes + bytes / 2) { padded } else { (w, h) })
}

fn mip_bytes((mut w, mut h): (u32, u32)) -> u64 {
    let mut bytes = 0u64;
    while w > 0 && h > 0 {
        bytes += u64::from(w) * u64::from(h) * 4;
        if (w, h) == (1, 1) {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Warm {
    Nothing,
    Swap,
    Full,
}

fn retention(extent: (u32, u32), image_bytes: u64, budget: u64) -> Warm {
    let plane = u64::from(extent.0) * u64::from(extent.1) * 4;
    let swap = plane * u64::from(BACK_BUFFERS);
    if swap > MAX_WARM_SWAP || swap > budget {
        Warm::Nothing
    } else if swap + image_bytes > budget {
        Warm::Swap
    } else {
        Warm::Full
    }
}

/// Keep only a weak key. A new Arc with the same dimensions may reuse
/// storage but never the previous pixels, even after allocator reuse.
struct Snapshot {
    source: Weak<Frame>,
    size: (u32, u32),
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

struct Upload {
    extent: (u32, u32),
    texture: ID3D11Texture2D,
}

impl Upload {
    fn new(dev: &ID3D11Device, extent: (u32, u32), initial: Option<&Frame>) -> Option<Self> {
        // On the cold path the driver can populate all the rows as part
        // of allocation. It must never read padding from the Pixmap.
        let extent = initial.map_or(extent, |p| (p.width(), p.height()));
        let data = initial.map(|p| D3D11_SUBRESOURCE_DATA {
            pSysMem: p.data().as_ptr().cast(),
            SysMemPitch: p.width() * 4,
            SysMemSlicePitch: 0,
        });
        let desc = D3D11_TEXTURE2D_DESC {
            Width: extent.0,
            Height: extent.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: FMT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        let mut texture = None;
        let ptr = data.as_ref().map(std::ptr::from_ref);
        unsafe { dev.CreateTexture2D(&desc, ptr, Some(&mut texture)) }.ok()?;
        Some(Self { extent, texture: texture? })
    }

    /// One non-blocking map per page. Narrow windows fit several vertical
    /// strips side by side. Each strip is copied back to its exact row in the
    /// destination before generating any mip levels.
    fn transfer(
        &self,
        ctx: &ID3D11DeviceContext,
        dst: &ID3D11Texture2D,
        img: &Frame,
        top: u32,
        cols: u32,
    ) -> bool {
        let (width, height) = self.extent;
        let w = img.width();
        let step = if cols == 1 { w } else { w.next_multiple_of(16) };
        if cols == 0 || step > width / cols || top >= img.height() {
            return false;
        }
        let rows = (img.height() - top).min(height * cols);
        let stride = w as usize * 4;
        let offset = top as usize * stride;
        let source = &img.data()[offset..offset + rows as usize * stride];
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            if ctx.Map(&self.texture, 0, D3D11_MAP_WRITE, flags, Some(&mut map)).is_err() {
                return false;
            }
            let pitch = map.RowPitch as usize;
            let ptr = map.pData.cast::<u8>();
            if ptr.is_null() || pitch < width as usize * 4 {
                ctx.Unmap(&self.texture, 0);
                return false;
            }
            // The checked step keeps every column inside the mapped row.
            // No reads from write-combined storage, including its padding.
            if stride == pitch {
                std::ptr::copy_nonoverlapping(source.as_ptr(), ptr, source.len());
            } else {
                for (x, strip) in source.chunks(height as usize * stride).enumerate() {
                    let out = ptr.add(x * step as usize * 4);
                    for (y, row) in strip.chunks_exact(stride).enumerate() {
                        std::ptr::copy_nonoverlapping(row.as_ptr(), out.add(y * pitch), stride);
                    }
                }
            }
            ctx.Unmap(&self.texture, 0);
            for column in 0..rows.div_ceil(height) {
                let y = column * height;
                let left = column * step;
                let rect = D3D11_BOX {
                    left, top: 0, front: 0, right: left + w, bottom: height.min(rows - y), back: 1,
                };
                ctx.CopySubresourceRegion(dst, 0, 0, top + y, 0, &self.texture, 0, Some(&rect));
            }
        }
        true
    }
}

// Replacing whole transfer textures at each size increase leaves several
// driver allocations resident during one gesture burst. Grow only by the
// missing pages. An unusual aspect ratio keeps the ordinary single texture.
struct Transfer {
    extent: (u32, u32),
    cols: u32,
    pages: usize,
}

impl Transfer {
    // Seven pages cover 2560x1440 in 14.77 MiB. A portrait client or
    // multiple narrower strips reuse the same storage without resampling.
    const PAGE: (u32, u32) = (2560, 216);

    fn plan((w, h): (u32, u32), previous: Option<(u32, u32)>, held: usize) -> Option<Self> {
        let fallback = upload_extent((w, h))?;
        let one = |extent| Self { extent, cols: 1, pages: 1 };
        if let Some(area) = previous.filter(|&(x, y)| x >= w && y >= h) {
            return Some(one(area));
        }
        let bytes = u64::from(w) * u64::from(h) * 4;
        let (x, y) = Self::PAGE;
        let cols = x / w.next_multiple_of(16);
        // A large first image goes straight to its native-size texture.
        // Repeated full-width gestures then need just one map and copy.
        let pooled = previous == Some(Self::PAGE);
        if cols > 0 && (pooled || w < x * 3 / 4) {
            let pages = h.div_ceil(cols * y);
            let total = u64::from(pages) * u64::from(x) * u64::from(y) * 4;
            // A smaller gesture can reuse the existing pool until idle,
            // but must not grow it solely to accommodate excessive padding.
            let fits = pooled && pages as usize <= held;
            if total <= MAX_UPLOAD && (fits || total <= bytes + bytes / 2) {
                return Some(Self { extent: Self::PAGE, cols, pages: pages as usize });
            }
        }
        // Retain direct creation with the initial pixels on a cold start.
        Some(one(if previous.is_none() { (w, h) } else { fallback }))
    }
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    resizes: u32,
    targets: u32,
    allocations: u32,
    uploads: u32,
    staged: u32,
    upload_buffers: u32,
}

// Each mesh is the window plus a margin around it (uv runs past 0..1 there). In window pixels the pixel
// shader cuts the rounded corners (antialiased) and draws a soft drop shadow in the margin, so the genie
// starts and ends looking like the real window instead of a square cut-out without a shadow.
#[cfg(not(genie_embedded))]
const SHADER: &str = include_str!("genie.hlsl");

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(h, msg, w, l),
    }
}

/// How a window is dressed: its size in screen pixels, the margin drawn around it, corner radius, and the
/// shadow (blur sigma, opacity, how far it drops down), all in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub w: f32,
    pub h: f32,
    pub margin: f32,
    pub radius: f32,
    pub sigma: f32,
    pub shadow: f32,
    pub drop: f32,
    pub(crate) contact: crate::genie::Contact,
}

impl Look {
    pub(crate) fn with_contact(mut self, icon: crate::genie::R, progress: f64) -> Self {
        self.contact = crate::genie::Contact::new(icon, progress);
        self
    }

    /// square corners, no shadow
    pub fn flat(w: f64, h: f64) -> Look {
        Look {
            w: w as f32,
            h: h as f32,
            margin: 0.0,
            radius: 0.0,
            sigma: 1.0,
            shadow: 0.0,
            drop: 0.0,
            contact: Default::default(),
        }
    }
}

pub struct Gpu {
    pub hwnd: HWND,
    renderer: Renderer,
    _target: IDCompositionTarget,
    _tree: PreparedTree,
}

// Independent from the overlay HWND so the first real draw command,
// including the driver's lazy shader compilation, can run off the UI.
struct Renderer {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    crop: Option<IDXGISwapChain2>,
    adapter: Option<IDXGIAdapter3>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    vbuf: ID3D11Buffer,
    cbuf: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
    blend: ID3D11BlendState,
    size: (u32, u32),   // logical viewport and window size
    extent: (u32, u32), // backing store may be slightly larger
    recent: (u32, u32), // dimensions only, never a second swap chain
    target: Option<ID3D11RenderTargetView>,
    // Only tests which inspect shader output request a staging copy.
    #[cfg(test)]
    readback: bool,
    #[cfg(test)]
    direct_upload: bool,
    #[cfg(test)]
    staging: Option<ID3D11Texture2D>,
    tex: Vec<Snapshot>,
    upload: Vec<Upload>,
    frame: Vec<ID3D11ShaderResourceView>,
    #[cfg(test)]
    counts: Counts,
}

#[cfg(not(genie_embedded))]
fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let mut code = None;
        let mut err = None;
        D3DCompile(
            SHADER.as_ptr() as _,
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut err),
        )?;
        let b = code.unwrap();
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

// SAFETY: Only DirectComposition's unbound device and visual move, exactly
// once, with the rest of the prepared pipeline. No HWND, target or apartment-
// bound COM object is transferred. DirectComposition objects are explicitly
// not thread bound: https://learn.microsoft.com/windows/win32/directcomp/basic-concepts
struct PreparedTree {
    device: IDCompositionDevice,
    visual: IDCompositionVisual,
}
unsafe impl Send for PreparedTree {}

/// Resources independent of the overlay HWND. D3D11 is created with
/// multithread protection. Transfer ownership only after shader setup is done.
/// The immediate context is used by one thread at a time.
pub(crate) struct Pipeline {
    tree: PreparedTree,
    renderer: Renderer,
}

impl Pipeline {
    /// A real press can arrive while this worker is still creating the
    /// device. Size the hidden swap chain here, before attaching any HWND.
    /// set_area always checks the actual bounds again on the UI thread.
    pub(crate) fn prepare_extent(&mut self, (w, h): (u32, u32)) -> bool {
        if !(1..=16384).contains(&w) || !(1..=16384).contains(&h)
            || u64::from(w) * u64::from(h) * 4 * u64::from(BACK_BUFFERS) > MAX_WARM_SWAP
            || self.renderer.warm_budget() < WARM_BYTES
        {
            return false;
        }
        self.renderer.set_extent(w, h).is_ok()
    }

    pub(crate) fn prepare() -> windows::core::Result<Self> {
        let (dev, ctx) =
            crate::gfx::d3d().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        unsafe {
            #[cfg(genie_embedded)]
            let (vsb, psb) = (
                include_bytes!(concat!(env!("OUT_DIR"), "/genie.vs")).as_slice(),
                include_bytes!(concat!(env!("OUT_DIR"), "/genie.ps")).as_slice(),
            );
            #[cfg(not(genie_embedded))]
            let (vsb, psb) = (compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?);
            let mut vs = None;
            dev.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let mut ps = None;
            dev.CreatePixelShader(&psb, None, Some(&mut ps))?;
            let elems = [
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: s!("POSITION"),
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    AlignedByteOffset: 0,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    ..Default::default()
                },
                D3D11_INPUT_ELEMENT_DESC {
                    SemanticName: s!("TEXCOORD"),
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                    ..Default::default()
                },
            ];
            let mut layout = None;
            dev.CreateInputLayout(&elems, &vsb, Some(&mut layout))?;
            let mut vbuf = None;
            dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: (crate::genie::ROWS as u32 + 1) * 2 * 16,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut vbuf),
            )?;
            let mut cbuf = None;
            dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 64,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut cbuf),
            )?;
            let mut sampler = None;
            dev.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            let mut raster = None;
            dev.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    MultisampleEnable: false.into(),
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut raster),
            )?;
            // premultiplied "over": windows in front cover those behind, corners and shadows blend
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            dev.CreateBlendState(&bd, Some(&mut blend))?;
            // CreateSwapChainForComposition can stall on a sleeping driver.
            // It needs no target window, so do this alongside shader setup.
            let dxgi: IDXGIDevice = dev.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 8,
                Height: 8,
                Format: FMT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: BACK_BUFFERS,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(&dev, &desc, None)?;
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let visual = device.CreateVisual()?;
            visual.SetContent(&swap)?;
            let mut renderer = Renderer {
                crop: swap.cast().ok(),
                adapter: adapter.cast().ok(),
                dev,
                ctx,
                swap,
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                layout: layout.unwrap(),
                vbuf: vbuf.unwrap(),
                cbuf: cbuf.unwrap(),
                sampler: sampler.unwrap(),
                raster: raster.unwrap(),
                blend: blend.unwrap(),
                size: (8, 8),
                extent: (8, 8),
                recent: (0, 0),
                target: None,
                tex: Vec::new(),
                upload: Vec::new(),
                frame: Vec::new(),
                #[cfg(test)]
                counts: Counts::default(),
                #[cfg(test)]
                readback: false,
                #[cfg(test)]
                direct_upload: false,
                #[cfg(test)]
                staging: None,
            };
            renderer.prime()?;
            Ok(Self {
                tree: PreparedTree { device, visual },
                renderer,
            })
        }
    }
}

impl Gpu {
    #[cfg(test)]
    pub fn new() -> windows::core::Result<Gpu> {
        Self::attach(Pipeline::prepare()?)
    }

    pub(crate) fn attach(pipeline: Pipeline) -> windows::core::Result<Gpu> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: hinst.into(),
                lpszClassName: w!("MacDockGenieGpu"),
                ..Default::default()
            };
            RegisterClassW(&wc);
            // layered + transparent = click-through; with no redirection bitmap the layered part costs nothing
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE,
                w!("MacDockGenieGpu"),
                w!("MacDock Genie"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )?;
            let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
            match Self::build(hwnd, pipeline) {
                Ok(g) => Ok(g),
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    Err(e)
                }
            }
        }
    }

    unsafe fn build(hwnd: HWND, pipeline: Pipeline) -> windows::core::Result<Gpu> {
        let Pipeline { tree, renderer } = pipeline;
        let target = tree.device.CreateTargetForHwnd(hwnd, true)?;
        target.SetRoot(&tree.visual)?;
        tree.device.Commit()?;
        Ok(Gpu {
            hwnd,
            renderer,
            _tree: tree,
            _target: target,
        })
    }

    pub fn set_area(&mut self, x: i32, y: i32, w: u32, h: u32) -> windows::core::Result<()> {
        self.renderer.set_extent(w, h)?;
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND::default(),
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        }
    }

    pub fn draw_many(
        &mut self,
        meshes: &[Mesh<'_>],
        origin: (f64, f64),
        alpha: f32,
        vertical: bool,
    ) -> windows::core::Result<()> {
        self.renderer.draw_many(meshes, origin, alpha, vertical)
    }

    #[cfg(test)]
    pub fn draw(
        &mut self,
        img: &Arc<Frame>,
        rows: &[(f64, f64, f64)],
        origin: (f64, f64),
        alpha: f32,
    ) -> windows::core::Result<()> {
        self.draw_many(&[(img, rows, Look::flat(1.0, 1.0))], origin, alpha, false)
    }

    pub fn release_texture(&mut self) {
        self.renderer.release_texture();
    }
    pub fn release_buffers(&mut self) {
        self.renderer.release_buffers();
    }
    pub fn trim_idle(&mut self) {
        self.renderer.trim_idle();
    }
}

impl Renderer {
    fn prime(&mut self) -> windows::core::Result<()> {
        // The composition tree has no target. This 8x8 transparent sample
        // warms the same texture, mip and shader paths as a user gesture.
        let sample = Arc::new(Frame::from(Pixmap::new(8, 8).ok_or(windows::Win32::Foundation::E_FAIL)?));
        self.target = Some(self.create_target()?);
        let result = self.draw_many(
            &[(&sample, &[(0., 8., 0.), (0., 8., 8.)], Look::flat(8., 8.))],
            (0., 0.),
            1.,
            false,
        );
        self.target = None;
        self.tex.clear();
        unsafe {
            self.ctx.ClearState();
            self.ctx.Flush();
        }
        #[cfg(test)]
        {
            self.counts = Counts::default();
        }
        result
    }

    fn resize(&mut self, size: (u32, u32)) -> windows::core::Result<()> {
        unsafe {
            self.ctx.OMSetRenderTargets(None, None);
            // All direct and indirect references must be released before ResizeBuffers.
            self.target = None;
            #[cfg(test)]
            {
                self.staging = None;
            }
            self.swap
                .ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.size = size;
        self.extent = size;
        #[cfg(test)]
        {
            self.counts.resizes += 1;
        }
        Ok(())
    }

    /// Crop a slightly larger backing store at 1:1. Hiding or reversing
    /// over a moving Dock icon can change the required area by a few pixels.
    fn fit(&mut self, size: (u32, u32)) -> windows::core::Result<()> {
        if self.size == size {
            return Ok(());
        }
        let Some(crop) = self.crop.clone() else {
            return self.resize(size);
        };
        let mut padded = (self.extent.0.max(size.0), self.extent.1.max(size.1));
        let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
        if area(padded) * 8 > area(size) * 9 {
            // A small chat window between two similarly sized clients still
            // gets its own exact (small) buffers. Keep only the previous size.
            let old = self.extent;
            self.resize(size)?;
            if area(old) * 4 * u64::from(BACK_BUFFERS) <= WARM_BYTES / 2 {
                self.recent = old;
            }
            return Ok(());
        }
        // When growing again, reuse that geometry if it also fits the
        // existing 12.5% crop limit. Never grow a working surface just for
        // this hint. Large surfaces stay exact to avoid a costly DWM copy.
        if padded != self.extent && self.recent.0 >= padded.0 && self.recent.1 >= padded.1
            && area(self.recent) * 8 <= area(size) * 9
        {
            padded = std::mem::take(&mut self.recent);
        }
        if self.extent != padded {
            // A normal growth uses one exact resize. A small cross-axis
            // change retains enough space for either direction.
            if padded == size {
                return self.resize(size);
            }
            if self.resize(padded).is_err() {
                return self.resize(size);
            }
        }
        if unsafe { crop.SetSourceSize(size.0, size.1) }.is_err() {
            // The optional DXGI 1.3 fast path is not required by the renderer.
            self.crop = None;
            return self.resize(size);
        }
        self.size = size;
        Ok(())
    }

    fn create_target(&self) -> windows::core::Result<ID3D11RenderTargetView> {
        unsafe {
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let mut rtv = None;
            self.dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            Ok(rtv.ok_or(windows::Win32::Foundation::E_FAIL)?)
        }
    }

    fn set_extent(&mut self, w: u32, h: u32) -> windows::core::Result<()> {
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        if self.size != (w, h) {
            if u64::from(w) * u64::from(h) * 4 * u64::from(BACK_BUFFERS) > MAX_WARM_SWAP {
                self.upload.clear();
            }
            // Retire a dead source before DXGI allocates the next backing
            // store. A live mesh (including a reversal) owns a strong Arc.
            // Identical extents can reuse even a dead source's allocation.
            self.tex.retain(|t| t.source.strong_count() != 0);
        }
        self.fit((w, h))?;
        if self.target.is_none() {
            self.target = Some(match self.create_target() {
                // If the padded target no longer fits, try the ordinary
                // exact allocation before falling back to the CPU.
                Err(_) if self.extent != (w, h) => {
                    self.resize((w, h))?;
                    self.create_target()?
                }
                target => target?,
            });
            #[cfg(test)]
            {
                self.counts.targets += 1;
            }
        }
        Ok(())
    }

    // Whole-image UpdateSubresource can leave differently sized command
    // buffers resident after a burst. Keep the transfer pool independent
    // of the destination, which always has the exact source dimensions.
    fn stage_upload(&mut self, dst: &ID3D11Texture2D, img: &Frame) -> bool {
        #[cfg(test)]
        if self.direct_upload {
            return false;
        }
        let size = (img.width(), img.height());
        let old = self.upload.first().map(|page| page.extent);
        let Some(plan) = Transfer::plan(size, old, self.upload.len()) else {
            self.upload.clear();
            return false;
        };
        if old != Some(plan.extent) {
            self.upload.clear();
        }
        let cold = old.is_none() && plan.extent == size;
        while self.upload.len() < plan.pages {
            let Some(page) = Upload::new(&self.dev, plan.extent, cold.then_some(img)) else {
                self.upload.clear();
                return false;
            };
            self.upload.push(page);
            #[cfg(test)]
            {
                self.counts.upload_buffers += 1;
            }
        }
        if cold {
            unsafe { self.ctx.CopySubresourceRegion(dst, 0, 0, 0, 0, &self.upload[0].texture, 0, None); }
            return true;
        }
        // A busy or failed mapping returns to a full UpdateSubresource. The
        // original pixels then replace even the pages already submitted.
        self.upload[..plan.pages].iter().enumerate().all(|(i, page)| {
            let top = i as u32 * plan.extent.1 * plan.cols;
            page.transfer(&self.ctx, dst, img, top, plan.cols)
        })
    }

    /// A live Arc owns immutable pixels. A different source can reuse the
    /// allocation only if no mesh in this frame references the old source.
    fn texture(
        &mut self,
        img: &Arc<Frame>,
        meshes: &[Mesh<'_>],
    ) -> windows::core::Result<ID3D11ShaderResourceView> {
        let key = Arc::as_ptr(img);
        if let Some(i) = self.tex.iter().position(|t| t.source.as_ptr() == key) {
            // Keep the frontmost mesh last for an immediate reverse.
            if i + 1 != self.tex.len() {
                self.tex[i..].rotate_left(1);
            }
            return Ok(self.tex.last().unwrap().view.clone());
        }
        let size = (img.width(), img.height());
        let unused = |t: &Snapshot| {
            !meshes
                .iter()
                .any(|(other, _, _)| Arc::as_ptr(other) == t.source.as_ptr())
        };
        unsafe {
            if !self.tex.is_empty() {
                self.ctx.PSSetShaderResources(0, Some(&[None]));
            }
            let (texture, view) = if let Some(i) = self.tex.iter().position(|t| t.size == size && unused(t)) {
                let old = self.tex.remove(i);
                (old.texture, old.view)
            } else {
                // A previous gesture must not grow the cache. Keep all
                // current sources, including groups of more than eight.
                self.tex.retain(|t| !unused(t));
                let mut texture = None;
                self.dev.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: size.0,
                        Height: size.1,
                        MipLevels: 0,
                        ArraySize: 1,
                        Format: FMT,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut texture),
                )?;
                let texture = texture.ok_or(windows::Win32::Foundation::E_FAIL)?;
                let mut view = None;
                self.dev
                    .CreateShaderResourceView(&texture, None, Some(&mut view))?;
                #[cfg(test)]
                {
                    self.counts.allocations += 1;
                }
                (texture, view.ok_or(windows::Win32::Foundation::E_FAIL)?)
            };
            if meshes.len() != 1 || !self.stage_upload(&texture, img) {
                self.ctx
                    .UpdateSubresource(&texture, 0, None, img.data().as_ptr() as _, size.0 * 4, 0);
            } else {
                #[cfg(test)]
                {
                    self.counts.staged += 1;
                }
            }
            self.ctx.GenerateMips(&view);
            #[cfg(test)]
            {
                self.counts.uploads += 1;
            }
            self.tex.push(Snapshot {
                source: Arc::downgrade(img),
                size,
                texture,
                view: view.clone(),
            });
            Ok(view)
        }
    }

    /// Draw the mesh; `rows` are (left, right, y) in screen pixels, `origin` is the window's top-left.
    /// `alpha` fades the whole mesh (premultiplied), 1.0 while it moves.
    /// Draw several meshes in one frame, the first at the back; each is (snapshot, rows, look) with rows as
    /// (left, right, y) in screen pixels around the window grown by `look.margin`; `origin` is the overlay's
    /// top-left. `alpha` fades them all.
    pub fn draw_many(
        &mut self,
        meshes: &[Mesh<'_>],
        origin: (f64, f64),
        alpha: f32,
        vertical: bool,
    ) -> windows::core::Result<()> {
        if meshes
            .iter()
            .any(|(_, rows, _)| !(2..=crate::genie::ROWS + 1).contains(&rows.len()))
        {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        if self.target.is_none() {
            return Ok(());
        }
        if meshes.len() != 1 {
            self.upload.clear();
        }
        // Generate mips before binding the pipeline. Keep only a reusable
        // list of COM handles, drained (also on draw failure) every frame.
        for (img, _, _) in meshes {
            match self.texture(img, meshes) {
                Ok(view) => self.frame.push(view),
                Err(e) => {
                    self.frame.clear();
                    return Err(e);
                }
            }
        }
        if self.tex.len() > meshes.len() {
            if meshes.is_empty() {
                unsafe {
                    self.ctx.PSSetShaderResources(0, Some(&[None]));
                }
            }
            self.tex.retain(|t| {
                meshes
                    .iter()
                    .any(|(img, _, _)| t.source.as_ptr() == Arc::as_ptr(img))
            });
        }
        let srvs = self.frame.drain(..);
        let rtv = self.target.as_ref().unwrap();
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            self.ctx.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 0.0]);
            self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.size.0 as f32,
                Height: self.size.1 as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]));
            self.ctx.RSSetState(&self.raster);
            self.ctx.IASetInputLayout(&self.layout);
            self.ctx
                .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            let (stride, offset) = (16u32, 0u32);
            self.ctx
                .IASetVertexBuffers(0, 1, Some(&Some(self.vbuf.clone())), Some(&stride), Some(&offset));
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            for (&(_, rows, k), srv) in meshes.iter().zip(srvs) {
                let n = rows.len() - 1;
                // The left Dock enumerates X right-to-left. UVs remain left-to-right.
                let reverse = vertical && rows[0].2 > rows[n].2;
                self.ctx
                    .Map(&self.cbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                let [x, y, inverse, strength] = k.contact.constants(origin);
                *(m.pData as *mut [f32; 16]) = [
                    self.size.0 as f32,
                    self.size.1 as f32,
                    alpha.clamp(0.0, 1.0),
                    k.radius,
                    k.w,
                    k.h,
                    k.sigma.max(0.01),
                    k.shadow,
                    k.drop,
                    0.0,
                    0.0,
                    0.0,
                    x,
                    y,
                    inverse,
                    strength,
                ];
                self.ctx.Unmap(&self.cbuf, 0);
                // uv past 0..1 over the margin
                let (mu, mv) = (k.margin / k.w.max(1.0), k.margin / k.h.max(1.0));
                self.ctx
                    .Map(&self.vbuf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                let v = std::slice::from_raw_parts_mut(m.pData as *mut [f32; 4], rows.len() * 2);
                for (i, &(a, b, c)) in rows.iter().enumerate() {
                    if vertical {
                        // (top, bottom, x): the strip stands on the screen's X and the texture's
                        // horizontal runs along it, so the shader's uv stays (across, down) the window
                        let col = if reverse { n - i } else { i };
                        let tu = -mu + (1.0 + 2.0 * mu) * col as f32 / n as f32;
                        let x = (c - origin.0) as f32;
                        v[i * 2] = [x, (a - origin.1) as f32, tu, -mv];
                        v[i * 2 + 1] = [x, (b - origin.1) as f32, tu, 1.0 + mv];
                    } else {
                        let (yy, tv) = (
                            (c - origin.1) as f32,
                            -mv + (1.0 + 2.0 * mv) * i as f32 / n as f32,
                        );
                        v[i * 2] = [(a - origin.0) as f32, yy, -mu, tv];
                        v[i * 2 + 1] = [(b - origin.0) as f32, yy, 1.0 + mu, tv];
                    }
                }
                self.ctx.Unmap(&self.vbuf, 0);
                self.ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
                self.ctx.Draw((rows.len() * 2) as u32, 0);
            }
            // D3D11 flip model rotates buffer zero on Present. Rebind the RTV
            // for each frame. Capture before the flip in pixel tests only.
            #[cfg(test)]
            if self.readback {
                let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
                if self.staging.is_none() {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    back.GetDesc(&mut desc);
                    desc.Usage = D3D11_USAGE_STAGING;
                    desc.BindFlags = 0;
                    desc.MiscFlags = 0;
                    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    self.dev.CreateTexture2D(&desc, None, Some(&mut self.staging))?;
                }
                if let Some(ref out) = self.staging {
                    self.ctx.CopyResource(out, &back);
                }
            }
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    /// Release a finished group. Keep at most its front allocation for
    /// the short reversal window, without pinning any CPU-side pixels.
    pub fn release_texture(&mut self) {
        self.frame.clear();
        if self.tex.is_empty() {
            return;
        }
        unsafe {
            self.ctx.PSSetShaderResources(0, Some(&[None]));
        }
        let front = self.tex.pop().filter(|t| mip_bytes(t.size) <= MAX_WARM_IMAGE);
        self.tex.clear();
        self.tex.extend(front);
    }

    /// Respect the OS process budget on older and integrated GPUs as
    /// well. No DXGI query in the frame loop and no new timer.
    fn warm_budget(&self) -> u64 {
        let Some(adapter) = &self.adapter else {
            return UNKNOWN_BUDGET;
        };
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        if unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_err()
            || info.Budget == 0
        {
            return UNKNOWN_BUDGET;
        }
        if info.Budget.saturating_sub(info.CurrentUsage) < 2 * WARM_BYTES {
            return 0;
        }
        WARM_BYTES
    }

    /// Called once after hiding. Preserve the same swap chain for the
    /// next click and avoid a blocking clear/flush on this hot path.
    pub fn release_buffers(&mut self) {
        self.release_under(self.warm_budget());
    }

    fn release_under(&mut self, budget: u64) {
        if budget < WARM_BYTES {
            self.upload.clear();
            self.recent = (0, 0);
        }
        let image_bytes = self.tex.iter().map(|t| mip_bytes(t.size)).sum();
        match retention(self.extent, image_bytes, budget) {
            Warm::Full => unsafe {
                self.ctx.OMSetRenderTargets(None, None);
            },
            Warm::Swap => unsafe {
                self.upload.clear();
                self.ctx.OMSetRenderTargets(None, None);
                self.ctx.PSSetShaderResources(0, Some(&[None]));
                self.tex.clear();
            },
            Warm::Nothing => self.trim_idle(),
        }
    }

    /// Idle timeout or memory pressure. Release large resources but leave
    /// the device and compiled pipeline to the existing cool-down timer.
    pub fn trim_idle(&mut self) {
        self.upload.clear();
        self.recent = (0, 0);
        if self.extent == (1, 1) && self.target.is_none() && self.tex.is_empty() {
            return;
        }
        self.frame.clear();
        self.tex.clear();
        self.target = None;
        unsafe {
            self.ctx.ClearState();
            self.ctx.Flush();
        }
        if self.extent != (1, 1) {
            let _ = self.resize((1, 1));
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            // Device loss or display changes can bypass normal teardown.
            self.renderer.ctx.ClearState();
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genie::{shape_toward, Pour, R};
    fn probe() -> Gpu {
        let mut g = Gpu::new().unwrap();
        g.renderer.readback = true;
        g
    }

    /// Inspect only the synthetic frame saved before Present.
    unsafe fn pixels(g: &Gpu) -> Vec<[u8; 4]> {
        let out = g.renderer.staging.as_ref().unwrap();
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        g.renderer
            .ctx
            .Map(out, 0, D3D11_MAP_READ, 0, Some(&mut m))
            .unwrap();
        let mut data = Vec::with_capacity((g.renderer.size.0 * g.renderer.size.1) as usize);
        for j in 0..g.renderer.size.1 {
            let p = (m.pData as *const u8).add((m.RowPitch * j) as usize);
            data.extend_from_slice(std::slice::from_raw_parts(
                p as *const [u8; 4],
                g.renderer.size.0 as usize,
            ));
        }
        g.renderer.ctx.Unmap(out, 0);
        data
    }

    #[test]
    #[ignore = "requires Direct3D 11 and a compositor"]
    fn hidden_d3d_mesh_is_upright_and_reaches_icon_centres() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        g.set_area(0, 0, 360, 220).unwrap();
        assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
        let mut image = Pixmap::new(176, 96).unwrap();
        for (i, pixel) in image.data_mut().chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(&[
                if i % 176 < 88 { 42 } else { 223 },
                if i / 176 < 48 { 32 } else { 204 },
                90,
                255,
            ]);
        }
        let img = Arc::new(Frame::from(image));
        let win = R {
            x: 81.,
            y: 39.,
            w: 176.,
            h: 96.,
        };
        let look = Look::flat(win.w, win.h);
        for (pour, x, y) in [
            (Pour::Left, 4., 80.),
            (Pour::Right, 300., 80.),
            (Pour::Down, 154., 164.),
        ] {
            let icon = R { x, y, w: 40., h: 40. };
            for p in [0., 0.83, 1.] {
                let rows = shape_toward(win, icon, p, pour);
                g.draw_many(
                    &[(&img, &rows, look.with_contact(icon, p))],
                    (0., 0.),
                    1.,
                    pour != Pour::Down,
                )
                .unwrap();
                let pixels = unsafe { pixels(&g) };
                if p == 0. {
                    for (x, y, blue, green) in [
                        (109, 62, 42, 32),
                        (219, 62, 223, 32),
                        (109, 111, 42, 204),
                        (219, 111, 223, 204),
                    ] {
                        let actual = pixels[y * 360 + x];
                        assert!(
                            actual[0].abs_diff(blue) <= 1 && actual[1].abs_diff(green) <= 1 && actual[3] == 255,
                            "{pour:?} at ({x},{y}) got {actual:?}"
                        );
                    }
                } else if p == 1. {
                    assert!(
                        pixels.iter().all(|p| p[3] == 0),
                        "{pour:?} left a visible surface"
                    );
                } else {
                    let distance = pixels
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c[3] > 64)
                        .map(|(i, _)| {
                            ((i % 360) as f64 + 0.5 - x - 20.).hypot((i / 360) as f64 + 0.5 - y - 20.)
                        })
                        .fold(f64::INFINITY, f64::min);
                    println!("{pour:?} nearest visible pixel {distance:.3} px");
                    assert!(distance < 1.5, "{pour:?} gap: {distance}");
                }
            }
        }
        g.release_texture();
        g.release_buffers();
        g.trim_idle();
        assert!(g.renderer.tex.is_empty() && g.renderer.target.is_none());
    }

    #[test]
    #[ignore = "uses a hidden Direct3D 11 overlay and a synthetic checkerboard"]
    fn hidden_d3d_contact_softens_only_the_live_target() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        let (w, h) = (320usize, 200usize);
        g.set_area(-340, 10, w as u32, h as u32).unwrap();
        assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
        let mut image = Pixmap::new(w as u32, h as u32).unwrap();
        for (i, px) in image.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let tone = if (i % w + i / w) % 2 == 0 { 246 } else { 12 };
            *px = [tone, tone, tone, 255];
        }
        let img = Arc::new(Frame::from(image));
        let base = Look::flat(w as f64, h as f64);
        let rows = [(-340., -20., 10.), (-340., -20., 210.)];
        let mut render = |k| {
            g.draw_many(&[(&img, &rows, k)], (-340., 10.), 1., false).unwrap();
            unsafe { pixels(&g) }
        };
        let plain = render(base);
        for (x, y) in [(80, 86), (227, 129)] {
            let icon = R {
                x: x as f64 - 340. + 0.5 - 20.,
                y: y as f64 + 10. + 0.5 - 20.,
                w: 40.,
                h: 40.,
            };
            assert_eq!(render(base.with_contact(icon, 0.)), plain);
            let new = render(base.with_contact(icon, 0.80));
            let pos = y * w + x;
            let center = new[pos];
            let edge = new[pos + 33];
            assert!(plain[pos][0].abs_diff(plain[pos + 1][0]) > 200);
            assert!(center[3].abs_diff(153) <= 2, "opacity {center:?}");
            assert!(center[0].abs_diff(new[pos + 1][0]) <= 3, "detail {center:?}");
            assert!(edge[3] > center[3] && edge[3] < 255);
            let mut max_diff = 0;
            for (i, (a, b)) in new.iter().zip(&plain).enumerate() {
                if (i % w).abs_diff(x).pow(2) + (i / w).abs_diff(y).pow(2) > 59 * 59 {
                    for channel in 0..4 {
                        max_diff = max_diff.max(a[channel].abs_diff(b[channel]));
                    }
                }
                assert!(a[..3].iter().all(|v| *v <= a[3]));
            }
            println!(
                "Icon at ({x},{y}), alpha {}/{} at centre/rim. Max change away from icon {max_diff}.",
                center[3], edge[3]
            );
            assert!(max_diff <= 1);
        }
    }

    fn latency(mut micros: Vec<u128>) -> (u128, u128) {
        micros.sort_unstable();
        let n = micros.len();
        (micros[(n - 1) / 2], micros[(n * 95).div_ceil(100) - 1])
    }

    fn local_bytes(g: &Gpu) -> Option<u64> {
        unsafe {
            let adapter: IDXGIAdapter3 = g
                .renderer
                .dev
                .cast::<IDXGIDevice>()
                .ok()?
                .GetAdapter()
                .ok()?
                .cast()
                .ok()?;
            let mut item = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut item)
                .ok()?;
            Some(item.CurrentUsage)
        }
    }

    #[test]
    #[ignore = "isolated desktop, repeated synthetic D3D11 animation, no screen capture"]
    fn repeated_hide_reverse_and_restore() {
        crate::desktop_tests::resource_test(
            "genie_gpu::tests::repeated_hide_reverse_and_restore",
            measure_repeat,
        );
    }

    fn measure_repeat() {
        use std::time::Instant;
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut image = Pixmap::new(1920, 978).unwrap();
        image.fill(tiny_skia::Color::from_rgba8(31, 64, 202, 255));
        let img = Arc::new(Frame::from(image));
        // Same device, shader, input, fixed work and readback boundary.
        // Only the timing of the full release changes between the runs.
        let mut g = probe();
        for immediate in [true, false] {
            let mut setup = Vec::new();
            let mut first = Vec::new();
            let mut release = Vec::new();
            let mut edges = Vec::new();
            let mut active = None;
            let mut hidden = None;
            let mut warm = 0;
            let base = local_bytes(&g);
            for iteration in 0..21 {
                let x = if iteration % 2 == 0 { -1900 } else { 10 };
                let origin = (x as f64, 40.);
                let r = R {
                    x: origin.0,
                    y: origin.1,
                    w: 1920.,
                    h: 978.,
                };
                let icon = R {
                    x: origin.0 + 1280.,
                    y: 1040.,
                    w: 44.,
                    h: 44.,
                };
                let look = Look::flat(r.w, r.h);
                let before = g.renderer.counts;
                let was_warm = g.renderer.target.is_some();
                let now = Instant::now();
                g.set_area(x, 40, 1920, 1050).unwrap();
                let start = now.elapsed().as_micros();
                assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
                let phase = if iteration % 2 == 0 {
                    [0., 0.33, 0.72, 0.33, 0.]
                } else {
                    [0.97, 0.81, 0.62, 0.24, 0.]
                };
                let mut submit = 0;
                for (i, p) in phase.into_iter().enumerate() {
                    let rows = shape_toward(r, icon, p, Pour::Down);
                    let mark = Instant::now();
                    g.draw_many(&[(&img, &rows, look.with_contact(icon, p))], origin, 1., false)
                        .unwrap();
                    if i == 0 {
                        submit = mark.elapsed().as_micros();
                    }
                }
                // Complete the GPU's work and verify the full-size return before
                // recording teardown. Readback is never part of the timings.
                let frame = unsafe { pixels(&g) };
                assert_eq!(frame[453 * 1920 + 655], [31, 64, 202, 255]);
                assert_eq!(frame[1049 * 1920 + 655], [0; 4]);
                if was_warm {
                    assert_eq!(before, g.renderer.counts);
                    warm += 1;
                }
                active = local_bytes(&g);
                let mark = Instant::now();
                g.release_texture();
                if immediate {
                    g.trim_idle();
                } else {
                    g.release_buffers();
                }
                let end = mark.elapsed().as_micros();
                hidden = local_bytes(&g);
                if iteration != 0 {
                    setup.push(start);
                    first.push(submit);
                    release.push(end);
                    edges.push(start + submit + end);
                }
            }
            println!("1920x1050, immediate trim {immediate}, 20 repeats, 5 frames/gesture. UI microseconds (median, p95): set_area {:?}, first submit {:?}, hide {:?}, sum {:?}. DXGI local process bytes base/active/hidden {:?}/{:?}/{:?}",
            latency(setup), latency(first), latency(release), latency(edges),base,active,hidden);
            println!(
                "Warm repeats without any resize, allocation or upload: {warm}/20. {:?}",
                g.renderer.counts
            );
            if immediate {
                assert_eq!(warm, 0);
            }
            g.trim_idle();
            g.renderer.counts = Counts::default();
        }
        let cooled = g.renderer.counts;
        g.trim_idle();
        assert_eq!(cooled, g.renderer.counts);
        assert_eq!(g.renderer.extent, (1, 1));
        assert!(g.renderer.target.is_none() && g.renderer.tex.is_empty() && g.renderer.frame.is_empty());
        std::thread::sleep(std::time::Duration::from_millis(100));
        println!("DXGI local process bytes after idle trim {:?}", local_bytes(&g));
        g.set_area(0, 0, 1920, 1050).unwrap();
        g.draw(&img, &[(0., 1920., 0.), (0., 1920., 978.)], (0., 0.), 1.)
            .unwrap();
        assert_eq!(unsafe { pixels(&g) }[450 * 1920 + 450], [31, 64, 202, 255]);
        assert_eq!(g.renderer.counts.uploads, cooled.uploads + 1);
        assert_eq!(g.renderer.counts.resizes, cooled.resizes + 1);
    }

    #[test]
    fn short_reversal_budget_drops_the_largest_buffers_first() {
        assert_eq!(mip_bytes((1, 1)), 4);
        assert_eq!(mip_bytes((2, 8)), 4 * (16 + 4 + 2 + 1));
        let full = (1920, 1080);
        let qhd = (2560, 1440);
        assert_eq!(retention(full, mip_bytes(full), WARM_BYTES), Warm::Full);
        assert_eq!(retention(qhd, mip_bytes(qhd), WARM_BYTES), Warm::Full);
        assert_eq!(retention(qhd, mip_bytes(qhd), UNKNOWN_BUDGET), Warm::Swap);
        assert_eq!(retention((2650, 1490), mip_bytes(qhd), WARM_BYTES), Warm::Full);
        assert_eq!(retention((2650, 1490), MAX_WARM_IMAGE, WARM_BYTES), Warm::Swap);
        assert_eq!(retention((2650, 1490), 0, 24 * MIB), Warm::Nothing);
        assert_eq!(retention((3840, 2160), 0, WARM_BYTES), Warm::Nothing);
        assert_eq!(retention((200, 100), 0, 0), Warm::Nothing);
    }

    #[test]
    fn upload_storage_is_bounded_and_never_changes_the_image_size() {
        for size in [(8, 8), (511, 512), (3840, 2160), (0, 900), (u32::MAX, u32::MAX)] {
            assert_eq!(upload_extent(size), None);
        }
        assert_eq!(upload_extent((512, 512)), Some((512, 512)));
        assert_eq!(upload_extent((2466, 1364)), Some((2560, 1536)));
        assert_eq!(upload_extent((2560, 1400)), Some((2560, 1536)));
        assert_eq!(upload_extent((2500, 1410)), Some((2560, 1536)));
        assert_eq!(upload_extent((8192, 32)), Some((8192, 32)));
        // Exact extent when aligning either axis would exceed 16 MiB.
        assert_eq!(upload_extent((2640, 1580)), Some((2640, 1580)));
        for w in (64..=16384).step_by(57) {
            for h in (1..=4096).step_by(43) {
                if let Some((x, y)) = upload_extent((w, h)) {
                    let bytes = u64::from(x) * u64::from(y) * 4;
                    assert!(x >= w && y >= h && bytes <= MAX_UPLOAD);
                    assert!(bytes <= u64::from(w) * u64::from(h) * 6);
                }
            }
        }
    }

    #[test]
    fn one_bounded_transfer_pool_grows_only_by_missing_pages() {
        let mut previous = None;
        let mut held = 0;
        for size in [
            (460, 842), (914, 834), (450, 838), (1970, 1080),
            (2048, 1118), (2466, 1364), (980, 960), (2560, 1440),
        ] {
            let plan = Transfer::plan(size, previous, held).unwrap();
            assert_eq!(plan.extent, Transfer::PAGE);
            held = held.max(plan.pages);
            previous = Some(plan.extent);
            assert!(held <= 7);
        }
        assert_eq!(held, 7);
        for width in (1..=8192).step_by(37) {
            for height in (1..=8192).step_by(47) {
                let size = (width, height);
                for (old, count) in [(None, 0), (previous, held)] {
                    let Some(t) = Transfer::plan(size, old, count) else {
                        assert!(upload_extent(size).is_none());
                        continue;
                    };
                    let (x, y) = t.extent;
                    let bytes = u64::from(x) * u64::from(y) * t.pages as u64 * 4;
                    assert!(bytes <= MAX_UPLOAD);
                    if old != Some(t.extent) || t.pages > count {
                        assert!(bytes <= u64::from(width) * u64::from(height) * 6);
                    }
                    let pitch = if t.cols == 1 { width } else { width.next_multiple_of(16) };
                    assert!(t.cols > 0 && pitch * t.cols <= x);
                    assert_eq!(t.pages, height.div_ceil(y * t.cols) as usize);
                }
            }
        }
    }

    #[test]
    #[ignore = "private desktop, direct and staged D3D11 pixel readback"]
    fn staged_upload_preserves_odd_rows_mips_and_releases_on_idle() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        let mut direct = probe();
        direct.renderer.direct_upload = true;
        for gpu in [&mut g, &mut direct] {
            gpu.set_area(0, 0, 690, 530).unwrap();
        }
        for (w, h, seed) in [
            (631, 487, 4), (640, 512, 177), (631, 487, 122), (573, 501, 67),
        ] {
            let mut img = Pixmap::new(w, h).unwrap();
            for (i, px) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % w as usize, i / w as usize);
                *px = [(x + seed) as u8, (y + seed) as u8, (x ^ y) as u8, 255];
            }
            let img = Arc::new(Frame::from(img));
            let look = Look::flat(w as f64, h as f64);
            for scale in [1., 0.277] {
                let right = w as f64 * scale;
                let rows = [(0., right, 0.), (0., right, h as f64 * scale)];
                g.draw_many(&[(&img, &rows, look)], (0., 0.), 1., false).unwrap();
                direct.draw_many(&[(&img, &rows, look)], (0., 0.), 1., false).unwrap();
                let (actual, reference) = unsafe { (pixels(&g), pixels(&direct)) };
                assert_eq!(actual.iter().zip(&reference).position(|(a, b)| a != b), None);
                assert_eq!(actual[529 * 690 + 689], [0; 4]);
            }
            g.release_texture();
            g.renderer.release_under(WARM_BYTES);
        }
        assert_eq!(g.renderer.counts.uploads, 4);
        assert_eq!(g.renderer.counts.staged, 4);
        // The first allocation takes the original image directly. One
        // growth is enough to accommodate all subsequent row pitches.
        assert_eq!(g.renderer.counts.upload_buffers, 2);
        assert_eq!(direct.renderer.counts.staged, 0);
        assert_eq!(g.renderer.upload.first().unwrap().extent, (640, 512));
        g.trim_idle();
        assert!(g.renderer.upload.is_empty());
    }

    #[test]
    #[ignore = "private desktop, GPU readback of synthetic odd rows, page edges and mips"]
    fn transfer_pages_match_whole_upload_after_growth_and_reuse() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        let mut reference = probe();
        reference.renderer.direct_upload = true;
        let sizes = [(463, 845), (915, 835), (2467, 1365), (981, 963), (2560, 1440)];
        for (seed, (w, h)) in sizes.into_iter().enumerate() {
            for renderer in [&mut g, &mut reference] {
                renderer.set_area(0, 0, w, h).unwrap();
            }
            let mut image = Pixmap::new(w, h).unwrap();
            for (i, px) in image.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i % w as usize, i / w as usize);
                *px = [(x + seed) as u8, (y ^ (seed * 17)) as u8, (x ^ y) as u8, 255];
            }
            let mut dib = crate::gfx::Surface::new(w,h).unwrap();
            dib.bytes().copy_from_slice(image.data());
            let native = Arc::new(Frame::captured(dib).unwrap());
            let img = Arc::new(Frame::from(image));
            let look = Look::flat(w as f64, h as f64);
            for scale in [1., 0.277] {
                let right = w as f64 * scale;
                let rows = [(0., right, 0.), (0., right, h as f64 * scale)];
                g.draw_many(&[(&native, &rows, look)], (0., 0.), 1., false).unwrap();
                reference.draw_many(&[(&img, &rows, look)], (0., 0.), 1., false).unwrap();
                let (actual, expected) = unsafe { (pixels(&g), pixels(&reference)) };
                let mismatch = actual.iter().zip(&expected).position(|(a, b)| a != b);
                assert_eq!(mismatch, None, "{w}x{h} scale {scale}");
            }
            g.release_texture();
            g.renderer.release_under(WARM_BYTES);
        }
        assert_eq!(g.renderer.counts.staged, sizes.len() as u32);
        assert_eq!(g.renderer.counts.upload_buffers, 7);
        assert_eq!(g.renderer.upload.len(), 7);
        g.renderer.release_under(0);
        assert!(g.renderer.upload.is_empty());
    }

    // Run in separate processes with and without MACDOCK_TEST_DIRECT_UPLOAD.
    // This changes only the upload, including in the release test profile.
    // Never pin a readback texture in this benchmark.
    #[test]
    #[ignore = "private desktop, synthetic D3D11 upload costs and process counters"]
    fn mixed_size_upload_costs() {
        crate::desktop_tests::resource_test("genie_gpu::tests::mixed_size_upload_costs", || {
            use crate::desktop_tests::{footprint, Desktop};
            use std::time::Instant;
            use windows::Win32::Graphics::Dwm::DwmFlush;

            let _desktop = Desktop::isolated();
            let repeated = [(2560, 1400)];
            let compact = [(522, 987), (974, 966), (2053, 1187), (2122, 1222)];
            let mixed = [
                (574, 1072), (1144, 1050), (1144, 1050), (570, 1078),
                (2466, 1364), (2560, 1400), (2560, 1400), (550, 1074),
                (2560, 1400), (570, 1074), (2560, 1400), (2560, 1400),
            ];
            let sizes: &[(u32, u32)] = match std::env::var("MACDOCK_TEST_UPLOAD_CASE").as_deref() {
                Ok("qhd") => &repeated,
                Ok("compact") => &compact,
                _ => &mixed,
            };
            let mut gpu = Gpu::new().unwrap();
            gpu.renderer.direct_upload = std::env::var_os("MACDOCK_TEST_DIRECT_UPLOAD").is_some();
            let mut setup = Vec::new();
            let mut later = Vec::new();
            let mut peak = (0, 0, 0);
            for (round, &(w, h)) in sizes.iter().cycle().take(24).enumerate() {
                let mut image = Pixmap::new(w, h).unwrap();
                image.fill(tiny_skia::Color::from_rgba8(25, (round * 6) as u8, 244, 255));
                let img = Arc::new(Frame::from(image));
                let win = R { x: 0., y: 0., w: w as f64, h: h as f64 };
                let icon = R { x: win.w / 2., y: win.h + 45., w: 44., h: 44. };
                let start = Instant::now();
                gpu.set_area(0, 0, w + 94, h + 126).unwrap();
                for i in 0..8 {
                    let t = Instant::now();
                    let p = i as f64 / 8.;
                    let rows = shape_toward(win, icon, p, Pour::Down);
                    let look = Look::flat(win.w, win.h).with_contact(icon, p);
                    gpu.draw_many(&[(&img, &rows, look)], (0., 0.), 1., false).unwrap();
                    if i == 0 {
                        setup.push(start.elapsed().as_micros());
                        unsafe { let _ = ShowWindow(gpu.hwnd, SW_SHOWNOACTIVATE); }
                    } else {
                        later.push(t.elapsed().as_micros());
                    }
                    let m = footprint();
                    peak = (peak.0.max(m.0), peak.1.max(m.1), peak.2.max(m.2));
                    unsafe { DwmFlush().unwrap(); }
                }
                unsafe { let _ = ShowWindow(gpu.hwnd, SW_HIDE); }
                gpu.release_texture();
                gpu.release_buffers();
            }
            let first = setup[0];
            let counts = gpu.renderer.counts;
            println!("direct={} first_us={} setup_us={:?} later_us={:?} peak_ws_commit_pws_kib={peak:?} {counts:?}",
                gpu.renderer.direct_upload, first, latency(setup), latency(later));
            assert_eq!(counts.uploads, 24);
            gpu.trim_idle();
            assert!(gpu.renderer.upload.is_empty());
        });
    }

    #[test]
    #[ignore = "private desktop, changing QHD sources with exact GPU readback"]
    fn qhd_burst_reuses_one_texture_and_releases_it_on_pressure() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        let (w, h) = (2560, 1400);
        let rows = [(0., w as f64, 0.), (0., w as f64, h as f64)];
        for tone in [17, 63, 139, 238] {
            let mut image = Pixmap::new(w, h).unwrap();
            image.fill(tiny_skia::Color::from_rgba8(tone, 83, 29, 255));
            let img = Arc::new(Frame::from(image));
            g.set_area(0, 0, w + 90, h + 90).unwrap();
            g.draw(&img, &rows, (0., 0.), 1.).unwrap();
            let sampled = unsafe { pixels(&g) };
            assert_eq!(sampled[(w as usize + 90) * 700 + 1280], [tone, 83, 29, 255]);
            assert_eq!(sampled.last().unwrap(), &[0; 4]);
            g.release_texture();
            g.renderer.release_under(WARM_BYTES);
            assert_eq!(Arc::strong_count(&img), 1);
            assert_eq!(g.renderer.tex.len(), 1);
        }
        assert_eq!(g.renderer.counts.allocations, 1);
        assert_eq!(g.renderer.counts.uploads, 4);
        assert_eq!(g.renderer.counts.upload_buffers, 1);
        assert_eq!(g.renderer.counts.staged, 4);
        assert_eq!(g.renderer.counts.resizes, 1);
        assert!(!g.renderer.upload.is_empty());
        g.renderer.release_under(WARM_BYTES - 1);
        assert!(g.renderer.upload.is_empty() && g.renderer.tex.len() == 1);
        // A different gesture must not carry an expired image through
        // the next large swap chain allocation.
        g.set_area(0, 0, 2120, 1348).unwrap();
        assert!(g.renderer.tex.is_empty());
        let small = Arc::new(Frame::from(Pixmap::new(128, 128).unwrap()));
        g.draw(&small, &rows, (0., 0.), 1.).unwrap();
        g.release_texture();
        g.renderer.release_under(WARM_BYTES);
        g.set_area(0, 0, 2180, 1348).unwrap();
        assert_eq!(g.renderer.tex.len(), 1, "keep a live reversal");
        g.renderer.release_under(0);
        assert_eq!(g.renderer.extent, (1, 1));
        assert!(g.renderer.tex.is_empty() && g.renderer.target.is_none() && g.renderer.upload.is_empty());
    }

    #[test]
    #[ignore = "private desktop, D3D11 crop and repeated reverse"]
    fn changing_source_extent_keeps_pixel_centres_and_transparent_borders() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        // Compare against a second, exact-size swap chain. Even the
        // original shader's subpixel corner coverage must match.
        let mut exact = probe();
        exact.renderer.crop = None;
        let mut image = Pixmap::new(320, 200).unwrap();
        for (i, c) in image.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *c = [
                if i % 2 == 0 { 240 } else { 5 },
                if i / 320 % 2 == 0 { 32 } else { 220 },
                64,
                255,
            ];
        }
        let img = Arc::new(Frame::from(image));
        let rows = [(-330., -10., 25.), (-330., -10., 225.)];
        for (w, h) in [
            (320, 200),
            (319, 199),
            (320, 200),
            (324, 198),
            (323, 200),
            (320, 200),
            (224, 128),
            (320, 200),
            (324, 200),
        ] {
            g.set_area(-330, 25, w, h).unwrap();
            assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
            assert_eq!(g.renderer.size, (w, h));
            unsafe {
                let desc = g.renderer.swap.GetDesc1().unwrap();
                assert_eq!((desc.Width, desc.Height), g.renderer.extent);
                if let Some(c) = g.renderer.crop.as_ref() {
                    let (mut x, mut y) = (0, 0);
                    c.GetSourceSize(&mut x, &mut y).unwrap();
                    assert_eq!((x, y), (w, h));
                }
            }
            g.draw(&img, &rows, (-330., 25.), 1.).unwrap();
            let p = unsafe { pixels(&g) };
            exact.set_area(-330, 25, w, h).unwrap();
            exact.draw(&img, &rows, (-330., 25.), 1.).unwrap();
            let reference = unsafe { pixels(&exact) };
            assert_eq!(p.len(), reference.len());
            for (i, (a, b)) in p.iter().zip(&reference).enumerate() {
                assert!(
                    a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1),
                    "crop {w}x{h} pixel {i}: {a:?}, exact {b:?}"
                );
                let (x, y) = (i % w as usize, i / w as usize);
                if x >= 320 || y >= 200 {
                    assert_eq!(*a, [0; 4]);
                }
                if (5..315).contains(&x) && (5..195).contains(&y) {
                    let expected = [
                        if x % 2 == 0 { 240 } else { 5 },
                        if y % 2 == 0 { 32 } else { 220 },
                        64,
                        255,
                    ];
                    assert!(a.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1));
                }
            }
        }
        assert_eq!(exact.renderer.counts.resizes, 9);
        assert_eq!(g.renderer.counts.allocations, 1);
        assert_eq!(g.renderer.counts.uploads, 1);
        if g.renderer.crop.is_some() {
            assert_eq!(g.renderer.counts.resizes, 4);
            g.set_area(0, 0, 180, 100).unwrap();
            assert_eq!(g.renderer.recent, (324, 200));
            g.renderer.release_under(0);
            assert_eq!(g.renderer.recent, (0, 0));
        }
        let n = g.renderer.counts;
        assert!(g.set_area(0, 0, 0, 180).is_err());
        assert!(g.set_area(0, 0, u32::MAX, 1).is_err());
        assert_eq!(g.renderer.counts, n);
        println!(
            "9 viewport changes, DXGI 1.3 crop {}, {:?}",
            g.renderer.crop.is_some(),
            g.renderer.counts
        );
    }

    #[test]
    #[ignore = "private desktop, one hidden pre-sized swap chain"]
    fn warm_extent_stays_bounded_and_final_geometry_wins() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut p = Pipeline::prepare().unwrap();
        assert!(!p.prepare_extent((0, 30)));
        assert!(!p.prepare_extent((u32::MAX, u32::MAX)));
        assert!(!p.prepare_extent((3840, 2160)));
        assert_eq!(p.renderer.counts.resizes, 0);
        let ready = p.prepare_extent((960, 576));
        let mut g = Gpu::attach(p).unwrap();
        assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
        if ready {
            assert_eq!(g.renderer.extent, (960, 576));
            g.set_area(-500, 12, 960, 576).unwrap();
            assert_eq!(g.renderer.counts.resizes, 1);
        }
        g.set_area(-500, 12, 697, 425).unwrap();
        assert_eq!(g.renderer.size, (697, 425));
        assert!(!unsafe { IsWindowVisible(g.hwnd) }.as_bool());
        println!("pre-sized before attaching={ready}");
    }

    #[test]
    #[ignore = "private desktop, synthetic D3D11 resources and no user input"]
    fn fresh_pixels_reuse_storage_without_aliasing_grouped_windows() {
        let _desktop = crate::desktop_tests::Desktop::isolated();
        let mut g = probe();
        g.set_area(0, 0, 360, 96).unwrap();
        let image = |v| {
            let mut p = Pixmap::new(40, 96).unwrap();
            p.fill(tiny_skia::Color::from_rgba8(v, 52, 147, 255));
            Arc::new(Frame::from(p))
        };
        let full = [(0., 40., 0.), (0., 40., 96.)];
        let first = image(23);
        g.draw(&first, &full, (0., 0.), 1.).unwrap();
        let second = image(208);
        for (pic, tone) in [(&second, 208), (&first, 23), (&second, 208)] {
            g.draw(pic, &full, (0., 0.), 1.).unwrap();
            assert_eq!(unsafe { pixels(&g) }[360 * 43 + 21], [tone, 52, 147, 255]);
        }
        assert_eq!((g.renderer.counts.allocations, g.renderer.counts.uploads), (1, 4));
        assert_eq!(Arc::strong_count(&second), 1);
        let mut shots: Vec<_> = (1..=8).map(image).collect();
        shots.push(second);
        let strips: Vec<_> = (0..9)
            .map(|i| {
                let x = i as f64 * 40.;
                [(x, x + 40., 0.), (x, x + 40., 96.)]
            })
            .collect();
        let mut stable = None;
        for invert in [false, true, false, true, false, true] {
            let meshes: Vec<_> = strips
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let image = &shots[if invert { 8 - i } else { i }];
                    (image, &r[..], Look::flat(40., 96.))
                })
                .collect();
            g.draw_many(&meshes, (0., 0.), 1., false).unwrap();
            let out = unsafe { pixels(&g) };
            for (i, (pic, _, _)) in meshes.iter().enumerate() {
                let sample = out[360 * 47 + i * 40 + 19];
                assert_eq!(sample, pic.data()[..4]);
            }
            assert_eq!(g.renderer.counts, *stable.get_or_insert(g.renderer.counts));
            assert!(g.renderer.frame.is_empty());
            assert_eq!(g.renderer.tex.len(), 9);
        }
        assert_eq!(
            (g.renderer.counts.allocations, g.renderer.counts.uploads),
            (9, 12)
        );
        g.release_texture();
        assert_eq!(g.renderer.tex.len(), 1);
        assert!(g.renderer.tex[0].source.as_ptr() == Arc::as_ptr(&shots[0]));
        drop(shots);
        assert_eq!(g.renderer.tex[0].source.strong_count(), 0);
        let next = image(63);
        g.draw(&next, &full, (0., 0.), 1.).unwrap();
        assert_eq!(unsafe { pixels(&g) }[360 * 53 + 13], [63, 52, 147, 255]);
        assert_eq!(
            (g.renderer.counts.allocations, g.renderer.counts.uploads),
            (9, 13)
        );

        // Exercise the same two low-memory paths as a large display,
        // without requiring a multi-hundred-MiB test allocation.
        g.release_texture();
        g.renderer.release_under(360 * 96 * 8);
        assert!(g.renderer.target.is_some() && g.renderer.tex.is_empty());
        assert_eq!(g.renderer.extent, (360, 96));
        let before = g.renderer.counts;
        g.set_area(0, 0, 360, 96).unwrap();
        g.draw(&next, &full, (0., 0.), 1.).unwrap();
        assert_eq!(
            g.renderer.counts,
            Counts {
                allocations: before.allocations + 1,
                uploads: before.uploads + 1,
                ..before
            }
        );
        assert_eq!(unsafe { pixels(&g) }[360 * 45 + 13], [63, 52, 147, 255]);
        g.release_texture();
        g.renderer.release_under(0);
        assert!(g.renderer.target.is_none() && g.renderer.tex.is_empty());
        assert_eq!(g.renderer.extent, (1, 1));
    }
}
