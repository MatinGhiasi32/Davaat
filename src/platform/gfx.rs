//! Direct3D 11 drawing into a flip-model swap chain shown through DirectComposition, plus Windows'
//! delegated ink trail, which lets the compositor draw the newest bit of ink without waiting for us.

use crate::ink::Vertex;
use crate::optin::PenGraphics;
use windows::core::{s, w, Interface, Result, BOOL, PCSTR};
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

const SHADER: &str = "
cbuffer C : register(b0) { float4 t; };
struct V { float4 pos : SV_Position; float4 col : COLOR; };
V vs(float2 p : POSITION, float4 c : COLOR) { V o; o.pos = float4(p * t.xy + t.zw, 0, 1); o.col = c; return o; }
float4 ps(V v) : SV_Target { return v.col; }
";

/// A vertex buffer that grows. New vertices are appended without touching the ones already there.
#[derive(Default)]
pub struct Mesh {
    buf: Option<ID3D11Buffer>,
    cap: usize,
    pub len: usize,
}

pub struct Gfx {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain2,
    pub waitable: HANDLE,
    dcomp: IDCompositionDesktopDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual2,
    trail: Option<IDCompositionDelegatedInkTrail>,
    trail_generation: Option<u32>,
    samples: u32,
    msaa: Option<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    back: Option<ID3D11Texture2D>,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cbuf: ID3D11Buffer,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    pub d2d: ID2D1DeviceContext,
    pub dwrite: IDWriteFactory,
    d2d_target: Option<ID2D1Bitmap1>,
    pub width: u32,
    pub height: u32,
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    let mut blob = None;
    unsafe {
        D3DCompile(SHADER.as_ptr() as _, SHADER.len(), None, None, None, entry, target, 0, 0, &mut blob, None)?;
        let b = blob.expect("D3DCompile succeeded without output");
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

/// Windows shows apps a fixed 60 Hz on a dynamic-refresh display unless this is called before any
/// swap chain exists.
pub fn see_real_refresh_rate() {
    let _ = unsafe { DXGIDisableVBlankVirtualization() };
}

/// Ask for the display's high refresh rate while the user is writing or scrolling.
pub fn boost_refresh(on: bool) {
    let _ = unsafe { DCompositionBoostCompositorClock(on) };
}

impl Gfx {
    pub fn new(hwnd: HWND, width: u32, height: u32, allowed: PenGraphics) -> Result<Gfx> {
        unsafe {
            let (mut device, mut ctx) = (None, None);
            let mut made = Err(windows::core::Error::empty());
            for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                made = D3D11CreateDevice(
                    None, driver, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx),
                );
                if made.is_ok() || !allowed.warp() {
                    break;
                }
            }
            made?;
            let (device, ctx) = (device.unwrap(), ctx.unwrap());
            let dxgi: IDXGIDevice1 = device.cast()?;
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width.max(1),
                Height: height.max(1),
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: SWAP_FLAGS.0 as u32,
                ..Default::default()
            };
            let swap: IDXGISwapChain2 = factory.CreateSwapChainForComposition(&device, &desc, None)?.cast()?;
            swap.SetMaximumFrameLatency(1)?;
            let waitable = swap.GetFrameLatencyWaitableObject();
            if waitable.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }

            let dcomp: IDCompositionDesktopDevice = DCompositionCreateDevice3(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            let trail = if !allowed.delegated_ink() { None } else { dcomp
                .cast::<IDCompositionInkTrailDevice>()
                .and_then(|d| d.CreateDelegatedInkTrailForSwapChain(&swap))
                .and_then(|t| {
                    // The trail only shows if it is the content of a visual above the page.
                    let v = dcomp.CreateVisual()?;
                    v.SetContent(&t)?;
                    visual.AddVisual(&v, true, None)?;
                    Ok(t)
                })
                .ok() };
            dcomp.Commit()?;

            let (vsb, psb) = (compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?);
            let (mut vs, mut ps, mut layout, mut cbuf, mut blend, mut raster) = (None, None, None, None, None, None);
            device.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            device.CreatePixelShader(&psb, None, Some(&mut ps))?;
            let el = |name, format, offset| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: name,
                Format: format,
                AlignedByteOffset: offset,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                ..Default::default()
            };
            device.CreateInputLayout(
                &[el(s!("POSITION"), DXGI_FORMAT_R32G32_FLOAT, 0), el(s!("COLOR"), DXGI_FORMAT_R8G8B8A8_UNORM, 8)],
                &vsb,
                Some(&mut layout),
            )?;
            let cdesc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&cdesc, None, Some(&mut cbuf))?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device.CreateBlendState(&bd, Some(&mut blend))?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                MultisampleEnable: true.into(),
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            device.CreateRasterizerState(&rd, Some(&mut raster))?;
            let samples = [8, 4, 2]
                .into_iter()
                .find(|&n| device.CheckMultisampleQualityLevels(FORMAT, n).is_ok_and(|q| q > 0))
                .unwrap_or(1);

            let d2df: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = d2df.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut g = Gfx {
                device, ctx, swap, waitable, dcomp, _target: target, _visual: visual, trail,
                trail_generation: None, samples, msaa: None, back: None,
                vs: vs.unwrap(), ps: ps.unwrap(), layout: layout.unwrap(), cbuf: cbuf.unwrap(),
                blend: blend.unwrap(), raster: raster.unwrap(), d2d, dwrite, d2d_target: None,
                width: width.max(1), height: height.max(1),
            };
            g.make_targets()?;
            Ok(g)
        }
    }

    pub fn has_trail(&self) -> bool {
        self.trail.is_some()
    }
    pub fn msaa_samples(&self) -> u32 {
        self.samples
    }

    fn make_targets(&mut self) -> Result<()> {
        unsafe {
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.width,
                Height: self.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: self.samples, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let (mut tex, mut rtv) = (None, None);
            self.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.unwrap();
            self.device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            self.msaa = Some((tex, rtv.unwrap()));
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: FORMAT, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            self.d2d_target = Some(self.d2d.CreateBitmapFromDxgiSurface(&back.cast::<IDXGISurface>()?, Some(&props))?);
            self.back = Some(back);
        }
        Ok(())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if (width, height) == (self.width, self.height) || width == 0 || height == 0 {
            return Ok(());
        }
        (self.width, self.height) = (width, height);
        self.msaa = None;
        self.back = None;
        self.d2d_target = None;
        unsafe {
            self.d2d.SetTarget(None);
            self.ctx.ClearState();
            self.ctx.Flush();
            self.swap.ResizeBuffers(0, width, height, DXGI_FORMAT_UNKNOWN, SWAP_FLAGS)?;
        }
        self.make_targets()
    }

    pub fn append(&self, m: &mut Mesh, v: &[Vertex]) -> Result<()> {
        const SIZE: usize = std::mem::size_of::<Vertex>();
        if v.is_empty() {
            return Ok(());
        }
        unsafe {
            if m.len + v.len() > m.cap {
                let cap = (m.len + v.len()).max(m.cap * 2).max(4096);
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: (cap * SIZE) as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
                    ..Default::default()
                };
                let mut new = None;
                self.device.CreateBuffer(&desc, None, Some(&mut new))?;
                let new = new.unwrap();
                if let (Some(old), true) = (&m.buf, m.len > 0) {
                    let b = D3D11_BOX { left: 0, top: 0, front: 0, right: (m.len * SIZE) as u32, bottom: 1, back: 1 };
                    self.ctx.CopySubresourceRegion(&new, 0, 0, 0, 0, old, 0, Some(&b));
                }
                m.buf = Some(new);
                m.cap = cap;
            }
            let b = D3D11_BOX {
                left: (m.len * SIZE) as u32,
                right: ((m.len + v.len()) * SIZE) as u32,
                top: 0, front: 0, bottom: 1, back: 1,
            };
            self.ctx.UpdateSubresource(m.buf.as_ref().unwrap(), 0, Some(&b), v.as_ptr() as _, 0, 0);
        }
        m.len += v.len();
        Ok(())
    }

    pub fn replace(&self, m: &mut Mesh, v: &[Vertex]) -> Result<()> {
        m.len = 0;
        self.append(m, v)
    }

    pub fn begin(&self, color: [u8; 3]) {
        let c = color.map(|v| v as f32 / 255.0);
        let rtv = &self.msaa.as_ref().unwrap().1;
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            self.ctx.ClearRenderTargetView(rtv, &[c[0], c[1], c[2], 1.0]);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                Width: self.width as f32, Height: self.height as f32, MaxDepth: 1.0, ..Default::default()
            }]));
            self.ctx.RSSetState(&self.raster);
            self.ctx.OMSetBlendState(&self.blend, None, u32::MAX);
            self.ctx.IASetInputLayout(&self.layout);
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.VSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
        }
    }

    /// Draws `m`, placing point (x, y) of its coordinates at the window's top-left, `scale` pixels per unit.
    pub fn draw(&self, m: &Mesh, x: f32, y: f32, scale: f32) {
        if m.len == 0 {
            return;
        }
        let (kx, ky) = (2.0 * scale / self.width as f32, -2.0 * scale / self.height as f32);
        let c = [kx, ky, -x * kx - 1.0, -y * ky + 1.0];
        unsafe {
            self.ctx.UpdateSubresource(&self.cbuf, 0, None, c.as_ptr() as _, 0, 0);
            let (stride, offset) = (std::mem::size_of::<Vertex>() as u32, 0u32);
            self.ctx.IASetVertexBuffers(0, 1, Some(&m.buf), Some(&stride), Some(&offset));
            self.ctx.Draw(m.len as u32, 0);
        }
    }

    /// Finishes the antialiased part; text goes on top afterwards.
    pub fn resolve(&self) {
        unsafe {
            self.ctx.OMSetRenderTargets(None, None);
            self.ctx.ResolveSubresource(self.back.as_ref().unwrap(), 0, &self.msaa.as_ref().unwrap().0, 0, FORMAT);
        }
    }

    pub fn text(&self, draw: impl FnOnce(&ID2D1DeviceContext)) -> Result<()> {
        unsafe {
            self.d2d.SetTarget(self.d2d_target.as_ref().unwrap());
            self.d2d.BeginDraw();
            draw(&self.d2d);
            let r = self.d2d.EndDraw(None, None);
            self.d2d.SetTarget(None);
            r
        }
    }

    pub fn text_format(&self, size: f32, bold: bool) -> Result<IDWriteTextFormat> {
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        unsafe {
            self.dwrite.CreateTextFormat(
                w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
            )
        }
    }

    /// Hands the frame to the compositor. Everything given to the ink trail so far is in this frame, so
    /// the trail drops those points at the same moment the frame appears.
    pub fn present(&mut self) -> Result<()> {
        unsafe {
            if let (Some(t), Some(g)) = (&self.trail, self.trail_generation.take()) {
                let _ = t.RemoveTrailPoints(g);
            }
            self.swap.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    pub fn trail_start(&mut self, color: [u8; 3]) {
        self.trail_generation = None;
        if let Some(t) = &self.trail {
            let c = color.map(|v| v as f32 / 255.0);
            let _ = unsafe { t.StartNewTrail(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: 1.0 }) };
        }
    }

    /// Points are (x, y, radius) in window pixels. `ahead` are guesses at where the pen is going.
    pub fn trail_add(&mut self, points: &[(f32, f32, f32)], ahead: &[(f32, f32, f32)]) {
        let Some(t) = &self.trail else { return };
        let conv = |p: &[(f32, f32, f32)]| -> Vec<DCompositionInkTrailPoint> {
            p.iter().map(|p| DCompositionInkTrailPoint { x: p.0, y: p.1, radius: p.2 }).collect()
        };
        let (a, b) = (conv(points), conv(ahead));
        let r = unsafe { if b.is_empty() { t.AddTrailPoints(&a) } else { t.AddTrailPointsWithPrediction(&a, &b) } };
        if let Ok(g) = r {
            self.trail_generation = Some(g);
        }
    }

    /// (presents shown, vertical blank they were shown at) as of the last completed frame.
    pub fn frame_stats(&self) -> Option<(u32, i64)> {
        let mut s = DXGI_FRAME_STATISTICS::default();
        unsafe { self.swap.GetFrameStatistics(&mut s) }.ok()?;
        Some((s.PresentCount, s.SyncQPCTime))
    }
    pub fn present_count(&self) -> u32 {
        unsafe { self.swap.GetLastPresentCount() }.unwrap_or(0)
    }

    /// Blocks until the GPU has finished everything so far. Only for benchmarks.
    pub fn finish_gpu(&self) {
        unsafe {
            let desc = D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 };
            let mut q = None;
            if self.device.CreateQuery(&desc, Some(&mut q)).is_err() {
                return;
            }
            let q = q.unwrap();
            self.ctx.End(&q);
            let mut done = BOOL(0);
            while self.ctx.GetData(&q, Some(&mut done as *mut _ as _), 4, 0).is_err() || !done.as_bool() {
                std::hint::spin_loop();
            }
        }
    }

    pub fn commit(&self) {
        let _ = unsafe { self.dcomp.Commit() };
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.waitable) };
    }
}
