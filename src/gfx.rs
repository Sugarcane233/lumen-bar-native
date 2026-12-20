// Shared D3D11 + DirectComposition + Direct2D/DirectWrite surface helpers.

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Image,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISurface, IDXGISwapChain1,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

pub struct Surface {
    _d3d: ID3D11Device,
    _ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    pub d2d: ID2D1DeviceContext,
    pub dwrite: IDWriteFactory,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    target_bmp: Option<ID2D1Bitmap1>,
    pub width: i32,
    pub height: i32,
}

impl Surface {
    pub unsafe fn new(hwnd: HWND, width: i32, height: i32) -> Option<Self> {
        let mut dev: Option<ID3D11Device> = None;
        let mut ctx3: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx3),
        )
        .ok()?;
        let dev = dev?;
        let ctx3 = ctx3?;
        let dxgi_dev: IDXGIDevice = dev.cast().ok()?;
        let factory: IDXGIFactory2 = CreateDXGIFactory1().ok()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1) as u32,
            Height: height.max(1) as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap = factory.CreateSwapChainForComposition(&dev, &desc, None::<&IDXGIOutput>).ok()?;

        let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_dev).ok()?;
        let target = dcomp.CreateTargetForHwnd(hwnd, true).ok()?;
        let visual = dcomp.CreateVisual().ok()?;
        visual.SetContent(&swap).ok()?;
        target.SetRoot(&visual).ok()?;
        dcomp.Commit().ok()?;

        let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let d2d_dev = d2d_factory.CreateDevice(&dxgi_dev).ok()?;
        let d2d = d2d_dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE).ok()?;
        let _ = d2d.SetDpi(96.0, 96.0);
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;

        let mut s = Self {
            _d3d: dev,
            _ctx: ctx3,
            swap,
            d2d,
            dwrite,
            _dcomp: dcomp,
            _target: target,
            _visual: visual,
            target_bmp: None,
            width: width.max(1),
            height: height.max(1),
        };
        s.bind_target();
        Some(s)
    }

    unsafe fn bind_target(&mut self) -> bool {
        let Ok(surface) = self.swap.GetBuffer::<IDXGISurface>(0) else { return false };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let Ok(bmp) = self.d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props)) else { return false };
        let Ok(img) = bmp.cast::<ID2D1Image>() else { return false };
        self.d2d.SetTarget(Some(&img));
        self.target_bmp = Some(bmp);
        true
    }

    pub unsafe fn resize(&mut self, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return;
        }
        self.d2d.SetTarget(None);
        self.target_bmp = None;
        let _ = self.swap.ResizeBuffers(2, w as u32, h as u32, DXGI_FORMAT_B8G8R8A8_UNORM, windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0));
        self.width = w;
        self.height = h;
        self.bind_target();
    }

    pub unsafe fn begin(&self) {
        self.d2d.BeginDraw();
        let clear = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        self.d2d.Clear(Some(&clear));
    }

    pub unsafe fn end(&self) {
        let _ = self.d2d.EndDraw(None, None);
        let _ = self.swap.Present(1, DXGI_PRESENT(0)).ok();
    }

    /// Hand the frame to DWM now, without blocking this thread on a vblank.
    /// Used by the island, whose clock is paced by DwmFlush on its own thread.
    pub unsafe fn end_async(&self) {
        let _ = self.d2d.EndDraw(None, None);
        let _ = self.swap.Present(0, DXGI_PRESENT(0)).ok();
    }
}

pub unsafe fn text_format(
    dwrite: &IDWriteFactory,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    align: DWRITE_TEXT_ALIGNMENT,
) -> Option<IDWriteTextFormat> {
    let fmt = dwrite
        .CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("zh-CN"),
        )
        .ok()?;
    let _ = fmt.SetTextAlignment(align);
    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    Some(fmt)
}

pub unsafe fn fill_rr(d2d: &ID2D1DeviceContext, rect: [f32; 4], radius: f32, color: D2D1_COLOR_F) {
    if let Ok(b) = d2d.CreateSolidColorBrush(&color, None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: rect[0], top: rect[1], right: rect[2], bottom: rect[3] },
            radiusX: radius,
            radiusY: radius,
        };
        d2d.FillRoundedRectangle(&rr, &b);
    }
}

pub unsafe fn stroke_rr(d2d: &ID2D1DeviceContext, rect: [f32; 4], radius: f32, color: D2D1_COLOR_F, width: f32) {
    if let Ok(b) = d2d.CreateSolidColorBrush(&color, None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: rect[0], top: rect[1], right: rect[2], bottom: rect[3] },
            radiusX: radius,
            radiusY: radius,
        };
        d2d.DrawRoundedRectangle(&rr, &b, width, None);
    }
}

pub unsafe fn draw_text(
    d2d: &ID2D1DeviceContext,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: [f32; 4],
    color: D2D1_COLOR_F,
) {
    if text.is_empty() {
        return;
    }
    if let Ok(b) = d2d.CreateSolidColorBrush(&color, None) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let r = D2D_RECT_F { left: rect[0], top: rect[1], right: rect[2], bottom: rect[3] };
        d2d.DrawText(&wide, fmt, &r, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }
}

pub unsafe fn make_icon_bitmap(d2d: &ID2D1DeviceContext, rgba: &[u8], w: u32, h: u32) -> Option<ID2D1Bitmap1> {
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.chunks_exact(4) {
        let a = px[3] as u32;
        bgra.push(((px[2] as u32 * a + 127) / 255) as u8);
        bgra.push(((px[1] as u32 * a + 127) / 255) as u8);
        bgra.push(((px[0] as u32 * a + 127) / 255) as u8);
        bgra.push(px[3]);
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    d2d.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(bgra.as_ptr().cast()), w * 4, &props).ok()
}

pub fn col(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn hit(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3]
}
