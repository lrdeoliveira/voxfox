//! The app icon, drawn by the program itself (own artwork): a small red fox
//! face made of a few flat shapes.

type Point = (f32, f32);

// The fox, in a 1×1 square with y pointing down.
const HEAD: [Point; 7] = [(0.20, 0.14), (0.40, 0.34), (0.60, 0.34), (0.80, 0.14), (0.85, 0.52), (0.50, 0.88), (0.15, 0.52)];
const LEFT_EAR: [Point; 3] = [(0.238, 0.232), (0.338, 0.332), (0.222, 0.405)];
const RIGHT_EAR: [Point; 3] = [(0.762, 0.232), (0.662, 0.332), (0.778, 0.405)];
const LEFT_CHEEK: [Point; 3] = [(0.15, 0.52), (0.405, 0.60), (0.50, 0.88)];
const RIGHT_CHEEK: [Point; 3] = [(0.85, 0.52), (0.595, 0.60), (0.50, 0.88)];
const EYES: [Point; 2] = [(0.365, 0.495), (0.635, 0.495)];
const EYE_RADIUS: f32 = 0.033;
const NOSE: Point = (0.50, 0.815);
const NOSE_RADIUS: Point = (0.052, 0.04);

const RED: [f32; 3] = [228.0, 67.0, 31.0];
const EAR: [f32; 3] = [92.0, 26.0, 16.0];
const CHEEK: [f32; 3] = [255.0, 245.0, 234.0];
const DARK: [f32; 3] = [36.0, 20.0, 15.0];
const TILE: [f32; 3] = [29.0, 27.0, 26.0];

fn inside(shape: &[Point], x: f32, y: f32) -> bool {
    let mut hit = false;
    let mut j = shape.len() - 1;
    for i in 0..shape.len() {
        let (xi, yi) = shape[i];
        let (xj, yj) = shape[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            hit = !hit;
        }
        j = i;
    }
    hit
}

/// The fox's color at a point of its 1×1 square, or None outside the fox.
fn fox_at(x: f32, y: f32) -> Option<[f32; 3]> {
    if !inside(&HEAD, x, y) {
        return None;
    }
    let (nx, ny) = ((x - NOSE.0) / NOSE_RADIUS.0, (y - NOSE.1) / NOSE_RADIUS.1);
    if nx * nx + ny * ny <= 1.0 {
        return Some(DARK);
    }
    if EYES.iter().any(|(ex, ey)| (x - ex).powi(2) + (y - ey).powi(2) <= EYE_RADIUS * EYE_RADIUS) {
        return Some(DARK);
    }
    if inside(&LEFT_CHEEK, x, y) || inside(&RIGHT_CHEEK, x, y) {
        return Some(CHEEK);
    }
    if inside(&LEFT_EAR, x, y) || inside(&RIGHT_EAR, x, y) {
        return Some(EAR);
    }
    Some(RED)
}

/// Draws a square picture by asking `paint` for the color (and coverage) of
/// several points inside each pixel, which smooths the edges.
fn render(size: u32, paint: impl Fn(f32, f32) -> Option<[f32; 3]>) -> Vec<u8> {
    let s = size as f32;
    let steps: u32 = if size >= 512 { 3 } else { 4 };
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0.0f32; 3];
            let mut covered = 0u32;
            for sy in 0..steps {
                for sx in 0..steps {
                    let fx = (x as f32 + (sx as f32 + 0.5) / steps as f32) / s;
                    let fy = (y as f32 + (sy as f32 + 0.5) / steps as f32) / s;
                    if let Some(color) = paint(fx, fy) {
                        for (total, part) in sum.iter_mut().zip(color) {
                            *total += part;
                        }
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let i = ((y * size + x) * 4) as usize;
            for c in 0..3 {
                pixels[i + c] = (sum[c] / covered as f32).round() as u8;
            }
            pixels[i + 3] = (covered as f32 / (steps * steps) as f32 * 255.0).round() as u8;
        }
    }
    pixels
}

/// The app icon: a dark rounded tile with the red fox on it.
pub fn rgba(size: u32) -> Vec<u8> {
    let (margin, radius) = (0.09f32, 0.2f32);
    // The fox sits a little smaller than the tile, centered.
    let (scale, top) = (0.80f32, 0.092f32);
    render(size, |x, y| {
        let cx = x.clamp(margin + radius, 1.0 - margin - radius);
        let cy = y.clamp(margin + radius, 1.0 - margin - radius);
        if (x - cx).powi(2) + (y - cy).powi(2) > radius * radius {
            return None;
        }
        let fx = (x - 0.5) / scale + 0.5;
        let fy = (y - top) / scale;
        Some(fox_at(fx, fy).unwrap_or(TILE))
    })
}

/// Only the fox, on a see-through background (the mark inside the window).
pub fn fox_rgba(size: u32) -> Vec<u8> {
    // The fox's own square has empty bands above and below; fill the picture.
    render(size, |x, y| fox_at(0.13 + x * 0.74, 0.13 + y * 0.76))
}

/// The same icon as a PNG file.
pub fn png(size: u32) -> Vec<u8> {
    let pixels = rgba(size);
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        if let Ok(mut writer) = encoder.write_header() {
            let _ = writer.write_image_data(&pixels);
        }
    }
    out
}
