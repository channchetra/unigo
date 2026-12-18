//! QR code rendering (SVG and PNG) for short links.
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};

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

fn build(data: &str) -> Result<QrCode, String> {
    QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)
        .map_err(|e| format!("failed to build QR code: {e}"))
}

pub fn render_svg(data: &str, dark: &str, light: &str, size: u32) -> Result<String, String> {
    let size = size.clamp(128, 2048);
    let dark = hex_string(parse_hex_color(dark, [23, 23, 23]));
    let light = hex_string(parse_hex_color(light, [255, 255, 255]));
    let code = build(data)?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(size, size)
        .dark_color(svg::Color(&dark))
        .light_color(svg::Color(&light))
        .quiet_zone(true)
        .build())
}

pub fn render_png(data: &str, dark: &str, light: &str, size: u32) -> Result<Vec<u8>, String> {
    use image::{ImageFormat, Rgb};
    let size = size.clamp(128, 2048);
    let dark = parse_hex_color(dark, [23, 23, 23]);
    let light = parse_hex_color(light, [255, 255, 255]);
    let code = build(data)?;
    let img = code
        .render::<Rgb<u8>>()
        .min_dimensions(size, size)
        .dark_color(Rgb(dark))
        .light_color(Rgb(light))
        .quiet_zone(true)
        .build();
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| format!("failed to encode PNG: {e}"))?;
    Ok(buf.into_inner())
}
