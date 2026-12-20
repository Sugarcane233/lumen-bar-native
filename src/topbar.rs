// Lumen Bar's floating liquid-glass layout. Drawn over the rounded rf-glass window.
// All coordinates here are client pixels of the bar capsule (not screen coordinates).

use super::*;

fn c(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Fit one line of text into the left slot. Lyrics can be much longer than an
/// app name, so trim on a character boundary and keep the ellipsis inside the
/// space before the tray cluster.
unsafe fn fit_label(dw: &IDWriteFactory, text: &str, fmt: &IDWriteTextFormat, max_w: f32) -> String {
    let width = |s: &str| -> Option<f32> {
        let wide: Vec<u16> = s.encode_utf16().collect();
        let layout = dw.CreateTextLayout(&wide, fmt, 4096.0, 120.0).ok()?;
        let mut metrics: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS = std::mem::zeroed();
        layout.GetMetrics(&mut metrics).ok()?;
        Some(metrics.width)
    };
    if width(text).is_some_and(|w| w <= max_w) {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut probe = String::with_capacity(out.len() + ch.len_utf8() + 3);
        probe.push_str(&out);
        probe.push(ch);
        probe.push('…');
        if width(&probe).is_some_and(|w| w <= max_w) {
            out.push(ch);
        } else {
            break;
        }
    }
    out.push('…');
    out
}

unsafe fn glass_fill(d2d: &ID2D1DeviceContext, l: f32, t: f32, r: f32, b: f32, radius: f32, color: D2D1_COLOR_F) {
    if r - l < 1.0 || b - t < 1.0 {
        return;
    }
    if let Ok(brush) = d2d.CreateSolidColorBrush(&color, None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: l, top: t, right: r, bottom: b },
            radiusX: radius,
            radiusY: radius,
        };
        d2d.FillRoundedRectangle(&rr, &brush);
    }
}

unsafe fn glass_stroke(d2d: &ID2D1DeviceContext, l: f32, t: f32, r: f32, b: f32, radius: f32, color: D2D1_COLOR_F, width: f32) {
    if let Ok(brush) = d2d.CreateSolidColorBrush(&color, None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: l, top: t, right: r, bottom: b },
            radiusX: radius,
            radiusY: radius,
        };
        d2d.DrawRoundedRectangle(&rr, &brush, width, None);
    }
}

impl App {
    pub(crate) unsafe fn render(&mut self) {
        let w = self.width as f32;
        let h = self.height as f32;
        let d2d = &self.d2d;
        let _ = d2d.BeginDraw();
        let _ = d2d.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        // The swap chain spans the full monitor band. Only the visible capsule is
        // translated into place; in edge mode the origin sits at (0, 0).
        let xf = windows_numerics::Matrix3x2 {
            M11: 1.0, M12: 0.0,
            M21: 0.0, M22: 1.0,
            M31: self.origin_x as f32, M32: self.origin_y as f32,
        };
        d2d.SetTransform(&xf);

        let dark = self.dark;
        let cfg = cfg_cell().lock().map(|g| g.clone()).unwrap_or_default();

        // Restrained luminous palette: deep blue ink on light glass, pearl ink on smoked glass.
        let ink = if dark { c(0.957, 0.976, 1.0, 1.0) } else { c(0.055, 0.118, 0.216, 1.0) };
        let ink_soft = if dark { c(0.89, 0.94, 1.0, 0.74) } else { c(0.105, 0.19, 0.31, 0.66) };
        let accent = if dark { c(0.39, 0.80, 1.0, 1.0) } else { c(0.055, 0.46, 0.91, 1.0) };
        let surface = if dark { c(1.0, 1.0, 1.0, 0.075) } else { c(1.0, 1.0, 1.0, 0.36) };
        let surface_hot = if dark { c(0.55, 0.78, 1.0, 0.22) } else { c(1.0, 1.0, 1.0, 0.68) };
        let edge = if dark { c(1.0, 1.0, 1.0, 0.16) } else { c(1.0, 1.0, 1.0, 0.62) };
        let sheen = if dark { c(1.0, 0.97, 0.93, 0.16) } else { c(1.0, 1.0, 1.0, 0.58) };

        // A single hairline of light around the outside gives the capsule a crisp liquid boundary.
        if !self.edge_mode {
            glass_stroke(d2d, 0.8, 0.8, w - 0.8, h - 0.8, BAR_RADIUS - 0.8, sheen, 1.0);
        }

        let pill_t = BAR_PILL_INSET;
        let pill_b = h - BAR_PILL_INSET;
        let pill_r = (pill_b - pill_t) * 0.5;

        // ── rightmost clock capsule: content-hugging width, date soft / time strong ──
        let outer_r = w - 14.0;
        let clock_w = if cfg.show_date { 176.0 } else { 66.0 };
        let clock_l = outer_r - clock_w;
        self.clock_rect = Some([clock_l, pill_t, outer_r, pill_b]);
        glass_fill(d2d, clock_l, pill_t, outer_r, pill_b, pill_r, surface);
        glass_stroke(d2d, clock_l, pill_t, outer_r, pill_b, pill_r, edge, 0.8);

        if let Ok(brush) = d2d.CreateSolidColorBrush(&ink, None) {
            let time: Vec<u16> = self.last_time.encode_utf16().collect();
            let tr = if cfg.show_date {
                D2D_RECT_F { left: clock_l + 114.0, top: 0.0, right: outer_r - 13.0, bottom: h }
            } else {
                D2D_RECT_F { left: clock_l + 11.0, top: 0.0, right: outer_r - 11.0, bottom: h }
            };
            d2d.DrawText(&time, &self.fmt_time, &tr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        if cfg.show_date {
            if let Ok(brush) = d2d.CreateSolidColorBrush(&ink_soft, None) {
                let date: Vec<u16> = self.last_date.encode_utf16().collect();
                let dr = D2D_RECT_F { left: clock_l + 15.0, top: 0.0, right: clock_l + 112.0, bottom: h };
                d2d.DrawText(&date, &self.fmt_date, &dr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }

        // ── system capsule: Wi-Fi / volume / battery, every item drives the real width ──
        let wifi_w = if cfg.show_wifi { 18.0 } else { 0.0 };
        let vol_w = if cfg.show_volume { 18.0 } else { 0.0 };
        let batt_w = if cfg.show_battery { 58.0 } else { 0.0 };
        let n_items = (cfg.show_wifi as i32) + (cfg.show_volume as i32) + (cfg.show_battery as i32);
        let item_gap = 5.0;
        let side_pad = 12.0;
        let sys_w = wifi_w + vol_w + batt_w + item_gap * (n_items.saturating_sub(1)) as f32 + if n_items > 0 { side_pad * 2.0 } else { 0.0 };
        let sys_r = clock_l - 8.0;
        let sys_l = sys_r - sys_w;
        self.sys_rect = if sys_w > 0.0 { Some([sys_l, pill_t, sys_r, pill_b]) } else { None };
        if sys_w > 0.0 {
            glass_fill(d2d, sys_l, pill_t, sys_r, pill_b, pill_r, surface);
            glass_stroke(d2d, sys_l, pill_t, sys_r, pill_b, pill_r, edge, 0.8);
        }

        let mut cx = sys_l + side_pad;
        if let Ok(brush) = d2d.CreateSolidColorBrush(&ink, None) {
            if cfg.show_wifi {
                let icon: Vec<u16> = "\u{E701}".encode_utf16().collect();
                let r = D2D_RECT_F { left: cx, top: 0.0, right: cx + 18.0, bottom: h };
                d2d.DrawText(&icon, &self.fmt_icon, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                cx += 18.0 + item_gap;
            }
            if cfg.show_volume {
                let icon: Vec<u16> = "\u{E767}".encode_utf16().collect();
                let r = D2D_RECT_F { left: cx, top: 0.0, right: cx + 18.0, bottom: h };
                d2d.DrawText(&icon, &self.fmt_icon, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                cx += 18.0 + item_gap;
            }
            if cfg.show_battery {
                let bx = cx;
                let by = h * 0.5 - 5.5;
                let mut body_ink = ink;
                body_ink.a *= if dark { 0.68 } else { 0.58 };
                if let Ok(b) = d2d.CreateSolidColorBrush(&body_ink, None) {
                    let body = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: bx, top: by, right: bx + 21.0, bottom: by + 11.0 },
                        radiusX: 3.2,
                        radiusY: 3.2,
                    };
                    d2d.DrawRoundedRectangle(&body, &b, 1.25, None);
                }
                let pct = self.battery_pct.min(100);
                if pct > 0 {
                    let fill = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: bx + 2.0,
                            top: by + 2.0,
                            right: bx + 2.0 + 17.0 * pct as f32 / 100.0,
                            bottom: by + 9.0,
                        },
                        radiusX: 1.6,
                        radiusY: 1.6,
                    };
                    d2d.FillRoundedRectangle(&fill, &brush);
                }
                let nub = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: bx + 22.2, top: by + 3.4, right: bx + 24.0, bottom: by + 7.6 },
                    radiusX: 0.8,
                    radiusY: 0.8,
                };
                d2d.FillRoundedRectangle(&nub, &brush);
                let text: Vec<u16> = format!("{pct}%").encode_utf16().collect();
                let pr = D2D_RECT_F { left: bx + 29.0, top: 0.0, right: bx + 58.0, bottom: h };
                d2d.DrawText(&text, &self.fmt_pct, &pr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }

        // ── tray cluster: ellipsis and pinned icons share the same 28/30 px slot geometry ──
        let cluster_r = if self.sys_rect.is_some() { sys_l - 10.0 } else { clock_l - 8.0 };
        let n_icons = self.icons.len();
        let more_w = if cfg.show_more { 30.0 } else { 0.0 };
        let icons_w = 28.0 * n_icons as f32;
        let join_gap = if cfg.show_more && n_icons > 0 { 4.0 } else { 0.0 };
        let tray_w = more_w + join_gap + icons_w;
        let tray_l = cluster_r - tray_w;
        self.more_rect = None;
        self.icon_rects.clear();
        let slot_t = pill_t;
        let slot_b = pill_b;
        let slot_r = pill_r - 1.0;

        let mut tx = tray_l;
        if cfg.show_more {
            let slot = [tx, slot_t, tx + 30.0, slot_b];
            if self.hover_more {
                glass_fill(d2d, slot[0], slot[1], slot[2], slot[3], slot_r, surface_hot);
            }
            let glyph_color = if self.hover_more { accent } else { ink_soft };
            if let Ok(brush) = d2d.CreateSolidColorBrush(&glyph_color, None) {
                let more: Vec<u16> = "\u{E712}".encode_utf16().collect();
                let mr = D2D_RECT_F { left: slot[0], top: 0.0, right: slot[2], bottom: h };
                d2d.DrawText(&more, &self.fmt_icon, &mr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            self.more_rect = Some(slot);
            tx += 30.0 + join_gap;
        }
        for i in 0..n_icons {
            let cxi = tx + 14.0;
            let slot = (cxi - 14.0, slot_t, cxi + 14.0, slot_b);
            self.icon_rects.push(slot);
            if self.hover == Some(i) {
                glass_fill(d2d, slot.0, slot.1, slot.2, slot.3, slot_r, surface_hot);
            }
            let dest = D2D_RECT_F { left: cxi - 9.0, top: h * 0.5 - 9.0, right: cxi + 9.0, bottom: h * 0.5 + 9.0 };
            let _ = d2d.DrawBitmap(&self.icons[i], Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            tx += 28.0;
        }

        // ── left slot: while music is active it follows the sung lyric; with
        // no session it falls back to the quiet foreground-app label. ──
        let lyric_on = !self.last_lyric.is_empty();
        if lyric_on || cfg.show_front_app {
            if let Ok(brush) = d2d.CreateSolidColorBrush(&accent, None) {
                glass_fill(d2d, 24.0, h * 0.5 - 3.5, 31.0, h * 0.5 + 3.5, 3.5, accent);
            }
            // Label ink follows light/dark glass; the state dot keeps the accent.
            if let Ok(brush) = d2d.CreateSolidColorBrush(&ink, None) {
                let right = tray_l - 18.0;
                let slot_w = (right - 39.0).max(24.0);
                let source = if lyric_on { self.last_lyric.as_str() } else { self.last_app.as_str() };
                let fitted = fit_label(&self.dwrite, source, &self.fmt_name, slot_w);
                let label: Vec<u16> = fitted.encode_utf16().collect();
                let label_r = D2D_RECT_F { left: 39.0, top: 0.0, right: 39.0 + slot_w, bottom: h };
                d2d.DrawText(&label, &self.fmt_name, &label_r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }

        let _ = d2d.EndDraw(None, None);
        let _ = self.swap.Present(1, DXGI_PRESENT(0)).ok();
    }
}
