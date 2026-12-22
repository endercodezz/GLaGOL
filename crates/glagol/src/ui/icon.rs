//! The sphere with two eyes, as pixels. The build script uses this file too.

const DEEP: [f32; 3] = [18.0, 52.0, 232.0];
const MIDDLE: [f32; 3] = [30.0, 138.0, 255.0];
const LIGHT: [f32; 3] = [158.0, 238.0, 255.0];

/// The color of the sphere: `far` is 0 in its center and 1 on the edge.
/// The light falls from the upper left, and slow streams move inside.
pub fn shade(far: f32, angle: f32, time: f32) -> [u8; 3] {
    let light = (angle + 2.2).cos() * far;
    let stream = (angle * 2.0 + time + far * 3.0).sin() * far * 0.16;
    let place = (0.46 + light * 0.46 + stream).clamp(0.0, 1.0) * 2.0;
    let (from, to, part) = if place < 1.0 { (DEEP, MIDDLE, place) } else { (MIDDLE, LIGHT, place - 1.0) };
    std::array::from_fn(|index| (from[index] + (to[index] - from[index]) * part) as u8)
}

/// In RGBA, on a transparent background.
pub fn pixels(size: u32) -> Vec<u8> {
    let half = size as f32 / 2.0;
    let radius = half - 0.5;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let (x, y) = (column as f32 + 0.5 - half, row as f32 + 0.5 - half);
            let far = x.hypot(y);
            let color = shade((far / radius).min(1.0), y.atan2(x), 0.6);
            // Eyes: two upright bars with round ends.
            let (width, height) = (radius * 0.13, radius * 0.34);
            let (from_eye, along) = (x.abs() - radius * 0.32, (y.abs() - height + width).max(0.0));
            let eye = (width + 0.5 - from_eye.hypot(along)).clamp(0.0, 1.0);
            pixels.extend(color.map(|part| (f32::from(part) + (255.0 - f32::from(part)) * eye) as u8));
            pixels.push(((radius + 0.5 - far).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    pixels
}
