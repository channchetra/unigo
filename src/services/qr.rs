//! QR code rendering (SVG and PNG) with a full designer style set:
//! foreground/gradient colors, transparent background, module shapes,
//! custom eye/finder styles, quiet-zone margin and error correction level.
use image::{imageops::FilterType, ImageFormat, Rgba, RgbaImage};
use qrcode::types::Color as QrColor;
use qrcode::{EcLevel, QrCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrModuleStyle {
    Square,
    Rounded,
    Dots,
}

impl QrModuleStyle {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rounded" | "round" | "soft" => QrModuleStyle::Rounded,
            "dots" | "dot" | "circle" | "circles" => QrModuleStyle::Dots,
            _ => QrModuleStyle::Square,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrEyeStyle {
    Square,
    Rounded,
    Circle,
}

impl QrEyeStyle {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rounded" | "round" | "soft" => QrEyeStyle::Rounded,
            "circle" | "circles" | "round-circle" => QrEyeStyle::Circle,
            _ => QrEyeStyle::Square,
        }
    }
}

#[derive(Debug, Clone)]
pub struct QrStyle {
    pub ec: EcLevel,
    pub dark: [u8; 3],
    pub dark2: Option<[u8; 3]>,
    pub light: [u8; 3],
    pub transparent_bg: bool,
    pub module: QrModuleStyle,
    pub eye: QrEyeStyle,
    pub eye_color: Option<[u8; 3]>,
    pub margin: u32,
    pub size: u32,
}

impl Default for QrStyle {
    fn default() -> Self {
        QrStyle {
            ec: EcLevel::M,
            dark: [0, 0, 0],
            dark2: None,
            light: [255, 255, 255],
            transparent_bg: false,
            module: QrModuleStyle::Square,
            eye: QrEyeStyle::Square,
            eye_color: None,
            margin: 4,
            size: 512,
        }
    }
}

pub fn parse_ec_level(raw: &str) -> EcLevel {
    match raw.trim().to_ascii_lowercase().as_str() {
        "l" | "low" => EcLevel::L,
        "q" | "quartile" => EcLevel::Q,
        "h" | "high" => EcLevel::H,
        _ => EcLevel::M,
    }
}

pub fn parse_hex_color(input: &str, default: [u8; 3]) -> [u8; 3] {
    let s = input.trim();
    if s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&s[1..3], 16).unwrap_or(default[0]);
        let g = u8::from_str_radix(&s[3..5], 16).unwrap_or(default[1]);
        let b = u8::from_str_radix(&s[5..7], 16).unwrap_or(default[2]);
        [r, g, b]
    } else {
        default
    }
}

pub fn hex_string(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn build(data: &str, ec: EcLevel) -> Result<QrCode, String> {
    QrCode::with_error_correction_level(data.as_bytes(), ec)
        .map_err(|e| format!("failed to build QR code: {e}"))
}

fn is_finder(row: usize, col: usize, width: usize) -> bool {
    (row < 7 && col < 7)
        || (row < 7 && col >= width.saturating_sub(7))
        || (row >= width.saturating_sub(7) && col < 7)
}

fn lerp_color(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
    ]
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> String {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut s = String::new();
    s.push_str(&format!("M{:.3},{:.3} ", x + r, y));
    s.push_str(&format!("H{:.3} ", x + w - r));
    s.push_str(&format!("A{:.3},{:.3} 0 0 1 {:.3},{:.3} ", r, r, x + w, y + r));
    s.push_str(&format!("V{:.3} ", y + h - r));
    s.push_str(&format!("A{:.3},{:.3} 0 0 1 {:.3},{:.3} ", r, r, x + w - r, y + h));
    s.push_str(&format!("H{:.3} ", x + r));
    s.push_str(&format!("A{:.3},{:.3} 0 0 1 {:.3},{:.3} ", r, r, x, y + h - r));
    s.push_str(&format!("V{:.3} ", y + r));
    s.push_str(&format!("A{:.3},{:.3} 0 0 1 {:.3},{:.3} ", r, r, x + r, y));
    s.push('Z');
    s
}

fn eye_svg(style: QrEyeStyle, fill: &str, _bg_fill: Option<&str>, x: f32, y: f32) -> String {
    match style {
        QrEyeStyle::Square => {
            format!(
                "<g transform=\"translate({x:.3} {y:.3})\"><path d=\"M0 0h7v7H0Z M1 1h5v5H1Z\" fill=\"{fill}\" fill-rule=\"evenodd\"/><rect x=\"2\" y=\"2\" width=\"3\" height=\"3\" fill=\"{fill}\"/></g>"
            )
        }
        QrEyeStyle::Rounded => {
            let outer = rounded_rect_path(0.0, 0.0, 7.0, 7.0, 1.6);
            let hole = rounded_rect_path(1.0, 1.0, 5.0, 5.0, 1.0);
            let center = rounded_rect_path(2.0, 2.0, 3.0, 3.0, 0.8);
            format!(
                "<g transform=\"translate({x:.3} {y:.3})\"><path d=\"{outer} {hole}\" fill=\"{fill}\" fill-rule=\"evenodd\"/><path d=\"{center}\" fill=\"{fill}\"/></g>"
            )
        }
        QrEyeStyle::Circle => {
            format!(
                "<g transform=\"translate({x:.3} {y:.3})\"><circle cx=\"3.5\" cy=\"3.5\" r=\"3\" fill=\"none\" stroke=\"{fill}\" stroke-width=\"1\"/><circle cx=\"3.5\" cy=\"3.5\" r=\"1.5\" fill=\"{fill}\"/></g>"
            )
        }
    }
}

pub fn render_svg_with_style(data: &str, style: &QrStyle) -> Result<String, String> {
    let size = style.size.clamp(128, 2048);
    let code = build(data, style.ec)?;
    let width = code.width();
    let colors = code.to_colors();
    let margin = style.margin.min(8) as usize;
    let units = width + margin * 2;
    let dark = hex_string(style.dark);
    let light = hex_string(style.light);
    let main_fill = if style.dark2.is_some() {
        "url(#qrg)".to_string()
    } else {
        dark.clone()
    };
    let eye_fill = style
        .eye_color
        .or_else(|| if style.dark2.is_some() { Some(style.dark) } else { None })
        .map(hex_string)
        .unwrap_or_else(|| main_fill.clone());
    let bg_fill = if style.transparent_bg { None } else { Some(light.as_str()) };

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {units} {units}\" width=\"{size}\" height=\"{size}\" role=\"img\" aria-label=\"QR code\">"
    ));
    if let Some(second) = style.dark2 {
        svg.push_str(&format!(
            "<defs><linearGradient id=\"qrg\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"1\"><stop offset=\"0%\" stop-color=\"{}\"/><stop offset=\"100%\" stop-color=\"{}\"/></linearGradient></defs>",
            dark,
            hex_string(second)
        ));
    }
    if let Some(bg) = bg_fill {
        svg.push_str(&format!(
            "<rect width=\"{units}\" height=\"{units}\" fill=\"{bg}\"/>"
        ));
    }

    let mut module_paths = String::new();
    let mut circle_paths = String::new();
    for row in 0..width {
        for col in 0..width {
            if colors[row * width + col] != QrColor::Dark || is_finder(row, col, width) {
                continue;
            }
            let x = (col + margin) as f32;
            let y = (row + margin) as f32;
            match style.module {
                QrModuleStyle::Square => {
                    module_paths.push_str(&format!("M{x} {y}h1v1h-1Z"));
                }
                QrModuleStyle::Rounded => {
                    module_paths.push_str(&rounded_rect_path(x + 0.03, y + 0.03, 0.94, 0.94, 0.28));
                }
                QrModuleStyle::Dots => {
                    circle_paths.push_str(&format!(
                        "<circle cx=\"{:.3}\" cy=\"{:.3}\" r=\"0.44\"/>",
                        x + 0.5,
                        y + 0.5
                    ));
                }
            }
        }
    }
    if !module_paths.is_empty() {
        svg.push_str(&format!("<path d=\"{module_paths}\" fill=\"{main_fill}\"/>"));
    }
    if !circle_paths.is_empty() {
        svg.push_str(&format!(
            "<g fill=\"{main_fill}\">{circle_paths}</g>"
        ));
    }

    let fx = margin as f32;
    let fy = margin as f32;
    let right = (margin + width - 7) as f32;
    let bottom = (margin + width - 7) as f32;
    svg.push_str(&eye_svg(style.eye, &eye_fill, bg_fill, fx, fy));
    svg.push_str(&eye_svg(style.eye, &eye_fill, bg_fill, right, fy));
    svg.push_str(&eye_svg(style.eye, &eye_fill, bg_fill, fx, bottom));
    svg.push_str("</svg>");
    Ok(svg)
}

// ---- PNG rasterizer -------------------------------------------------------

fn inside_rounded(u: f32, v: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> bool {
    let r = r.min(w / 2.0).min(h / 2.0);
    let cx = u.clamp(x + r, x + w - r);
    let cy = v.clamp(y + r, y + h - r);
    let dx = u - cx;
    let dy = v - cy;
    if dx == 0.0 && dy == 0.0 {
        return true;
    }
    // Straight edges: if point lies beside the corner square, it's inside
    // whenever it is within the overall rectangle.
    let within_x = u >= x && u <= x + w;
    let within_y = v >= y && v <= y + h;
    if !within_x || !within_y {
        return false;
    }
    if (u >= x + r && u <= x + w - r) || (v >= y + r && v <= y + h - r) {
        return true;
    }
    dx * dx + dy * dy <= r * r
}

fn module_contains(shape: QrModuleStyle, u: f32, v: f32) -> bool {
    match shape {
        QrModuleStyle::Square => (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v),
        QrModuleStyle::Rounded => inside_rounded(u, v, 0.0, 0.0, 1.0, 1.0, 0.32),
        QrModuleStyle::Dots => {
            let dx = u - 0.5;
            let dy = v - 0.5;
            dx * dx + dy * dy <= 0.44 * 0.44
        }
    }
}

fn eye_contains(style: QrEyeStyle, u: f32, v: f32) -> bool {
    match style {
        QrEyeStyle::Square => {
            let outer = (0.0..7.0).contains(&u) && (0.0..7.0).contains(&v);
            let hole = (1.0..6.0).contains(&u) && (1.0..6.0).contains(&v);
            let center = (2.0..5.0).contains(&u) && (2.0..5.0).contains(&v);
            outer && (!hole || center)
        }
        QrEyeStyle::Rounded => {
            let outer = inside_rounded(u, v, 0.0, 0.0, 7.0, 7.0, 1.6);
            let hole = inside_rounded(u, v, 1.0, 1.0, 5.0, 5.0, 1.0);
            let center = inside_rounded(u, v, 2.0, 2.0, 3.0, 3.0, 0.8);
            outer && (!hole || center)
        }
        QrEyeStyle::Circle => {
            let dx = u - 3.5;
            let dy = v - 3.5;
            let d2 = dx * dx + dy * dy;
            (d2 <= 3.5 * 3.5) && (d2 >= 2.5 * 2.5 || d2 <= 1.5 * 1.5)
        }
    }
}

fn blend_pixel(img: &mut RgbaImage, px: u32, py: u32, color: [u8; 3], alpha: f32) {
    if px >= img.width() || py >= img.height() || alpha <= 0.0 {
        return;
    }
    let p = img.get_pixel_mut(px, py);
    let sa = alpha.clamp(0.0, 1.0);
    let da = p[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    for i in 0..3 {
        let src = color[i] as f32;
        let dst = p[i] as f32;
        let premul = src * sa + dst * da * (1.0 - sa);
        p[i] = (premul / out_a).round().clamp(0.0, 255.0) as u8;
    }
    p[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

pub fn render_png_with_style(data: &str, style: &QrStyle) -> Result<Vec<u8>, String> {
    let final_size = style.size.clamp(128, 2048);
    let work = final_size.max(1024).min(2048);
    let code = build(data, style.ec)?;
    let width = code.width();
    let colors = code.to_colors();
    let margin = style.margin.min(8) as usize;
    let units = width + margin * 2;
    let scale = work as f32 / units as f32;
    let offset = (work as f32 - units as f32 * scale) / 2.0;

    let bg = if style.transparent_bg {
        Rgba([0, 0, 0, 0])
    } else {
        Rgba([style.light[0], style.light[1], style.light[2], 255])
    };
    let mut img = RgbaImage::from_pixel(work, work, bg);

    let module_color = |row: usize, col: usize| -> [u8; 3] {
        match style.dark2 {
            Some(second) => {
                let t = if width > 1 {
                    (row + col) as f32 / (2.0 * (width - 1) as f32)
                } else {
                    0.0
                };
                lerp_color(style.dark, second, t)
            }
            None => style.dark,
        }
    };
    let eye_color = style
        .eye_color
        .or_else(|| if style.dark2.is_some() { Some(style.dark) } else { None })
        .unwrap_or(style.dark);

    // Draw dark modules with 2x2 coverage sampling for shape anti-aliasing.
    for row in 0..width {
        for col in 0..width {
            if colors[row * width + col] != QrColor::Dark || is_finder(row, col, width) {
                continue;
            }
            let x0 = offset + (col + margin) as f32 * scale;
            let y0 = offset + (row + margin) as f32 * scale;
            let color = module_color(row, col);
            let px0 = (x0.floor() as i64 - 1).max(0) as u32;
            let py0 = (y0.floor() as i64 - 1).max(0) as u32;
            let px1 = ((x0 + scale).ceil() as i64 + 1).min(work as i64) as u32;
            let py1 = ((y0 + scale).ceil() as i64 + 1).min(work as i64) as u32;
            for py in py0..py1 {
                for px in px0..px1 {
                    let mut hits = 0;
                    for sy in 0..2 {
                        for sx in 0..2 {
                            let u = ((px as f32 + (sx as f32 + 0.5) * 0.5) - x0) / scale;
                            let v = ((py as f32 + (sy as f32 + 0.5) * 0.5) - y0) / scale;
                            if module_contains(style.module, u, v) {
                                hits += 1;
                            }
                        }
                    }
                    if hits > 0 {
                        blend_pixel(&mut img, px, py, color, hits as f32 / 4.0);
                    }
                }
            }
        }
    }

    // Draw the three finder patterns.
    let eye_positions = [
        (margin as f32, margin as f32),
        ((margin + width - 7) as f32, margin as f32),
        (margin as f32, (margin + width - 7) as f32),
    ];
    for (ux, uy) in eye_positions {
        let x0 = offset + ux * scale;
        let y0 = offset + uy * scale;
        let px0 = (x0.floor() as i64 - 1).max(0) as u32;
        let py0 = (y0.floor() as i64 - 1).max(0) as u32;
        let px1 = ((x0 + 7.0 * scale).ceil() as i64 + 1).min(work as i64) as u32;
        let py1 = ((y0 + 7.0 * scale).ceil() as i64 + 1).min(work as i64) as u32;
        for py in py0..py1 {
            for px in px0..px1 {
                let mut hits = 0;
                for sy in 0..2 {
                    for sx in 0..2 {
                        let u = ((px as f32 + (sx as f32 + 0.5) * 0.5) - x0) / scale;
                        let v = ((py as f32 + (sy as f32 + 0.5) * 0.5) - y0) / scale;
                        if eye_contains(style.eye, u, v) {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    blend_pixel(&mut img, px, py, eye_color, hits as f32 / 4.0);
                }
            }
        }
    }

    let out = if work != final_size {
        image::imageops::resize(&img, final_size, final_size, FilterType::Lanczos3)
    } else {
        img
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(out)
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| format!("failed to encode PNG: {e}"))?;
    Ok(buf.into_inner())
}

/// Legacy helper kept for callers that only need the default style.
#[allow(dead_code)]
pub fn render_svg(data: &str, dark: &str, light: &str, size: u32) -> Result<String, String> {
    let style = QrStyle {
        dark: parse_hex_color(dark, [0, 0, 0]),
        light: parse_hex_color(light, [255, 255, 255]),
        size,
        ..QrStyle::default()
    };
    render_svg_with_style(data, &style)
}

/// Legacy helper kept for callers that only need the default style.
#[allow(dead_code)]
pub fn render_png(data: &str, dark: &str, light: &str, size: u32) -> Result<Vec<u8>, String> {
    let style = QrStyle {
        dark: parse_hex_color(dark, [0, 0, 0]),
        light: parse_hex_color(light, [255, 255, 255]),
        size,
        ..QrStyle::default()
    };
    render_png_with_style(data, &style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_styled_svg_and_png() {
        let style = QrStyle {
            ec: EcLevel::H,
            dark: [15, 23, 42],
            dark2: Some([124, 58, 237]),
            transparent_bg: true,
            light: [255, 255, 255],
            module: QrModuleStyle::Rounded,
            eye: QrEyeStyle::Circle,
            eye_color: Some([245, 197, 24]),
            margin: 2,
            size: 300,
        };
        let svg = render_svg_with_style("https://example.com/test", &style).unwrap();
        assert!(svg.contains("<linearGradient"));
        assert!(svg.contains("<circle"));
        assert!(svg.contains("fill=\"#f5c518\""));
        let png = render_png_with_style("https://example.com/test", &style).unwrap();
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
    }
}
