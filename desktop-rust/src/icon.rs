use tao::window::Icon as WindowIcon;
use tray_icon::Icon as TrayIcon;

/// Generates a crisp, antialiased 32x32 RGBA icon matching `assets/app.ico`:
/// dark slate-to-indigo rounded-square badge with 3 glowing AI nodes
/// (amber Claude top-left, emerald ChatGPT top-right, cyan Gemini bottom-center)
/// connected by glowing edges and a bright central hub dot.
pub fn rgba_icon_32() -> (Vec<u8>, u32, u32) {
    const W: usize = 32;
    const H: usize = 32;
    const SS: usize = 2; // 2x supersampling for crisp antialiasing without extra deps
    const SW: usize = W * SS;
    const SH: usize = H * SS;

    let mut hi = vec![0.0_f32; SW * SH * 4]; // premultiplied RGBA in [0..1]

    let blend = |buf: &mut [f32], x: usize, y: usize, r: f32, g: f32, b: f32, a: f32| {
        if x >= SW || y >= SH || a <= 0.0 {
            return;
        }
        let sa = a.clamp(0.0, 1.0);
        let idx = (y * SW + x) * 4;
        let inv = 1.0 - sa;
        buf[idx] = (r / 255.0).clamp(0.0, 1.0) * sa + buf[idx] * inv;
        buf[idx + 1] = (g / 255.0).clamp(0.0, 1.0) * sa + buf[idx + 1] * inv;
        buf[idx + 2] = (b / 255.0).clamp(0.0, 1.0) * sa + buf[idx + 2] * inv;
        buf[idx + 3] = sa + buf[idx + 3] * inv;
    };

    let dist_to_seg = |px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32| -> f32 {
        let abx = bx - ax;
        let aby = by - ay;
        let len2 = abx * abx + aby * aby;
        if len2 <= 0.0 {
            return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
        }
        let t = (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0);
        let cx = ax + abx * t;
        let cy = ay + aby * t;
        ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
    };

    let cx = 15.5_f32;
    let cy = 15.5_f32;
    let half = 14.2_f32;
    let radius = 6.6_f32;

    // 3 AI nodes: amber (Claude), emerald (ChatGPT), cyan (Gemini)
    let nodes: [(f32, f32, f32, f32, f32); 3] = [
        (9.3, 10.3, 245.0, 158.0, 11.0),
        (22.7, 10.3, 16.0, 185.0, 129.0),
        (16.0, 22.8, 56.0, 189.0, 248.0),
    ];
    let hub_x = 16.0_f32;
    let hub_y = 14.5_f32;

    let small_boost = 1.07_f32;
    let node_r = 3.55 * small_boost;
    let node_glow = 6.6 * small_boost;
    let edge_glow = 2.15 * small_boost;
    let edge_core = 1.05 * small_boost;
    let spoke_glow = 1.45 * small_boost;
    let hub_r = 1.95 * small_boost;

    let inv = 32.0 / SW as f32;
    for y in 0..SH {
        let py = (y as f32 + 0.5) * inv;
        for x in 0..SW {
            let px = (x as f32 + 0.5) * inv;

            let qx = (px - cx).abs() - (half - radius);
            let qy = (py - cy).abs() - (half - radius);
            let dist =
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            let aa_bg = (0.5 - dist).clamp(0.0, 1.0);
            if aa_bg <= 0.0 {
                continue;
            }

            // Diagonal dark slate (#0f172a) -> deep indigo (#1e1b4b)
            let t = ((px + py) / 64.0).clamp(0.0, 1.0);
            let mut bg_r = 15.0 + (30.0 - 15.0) * t;
            let mut bg_g = 23.0 + (27.0 - 23.0) * t;
            let mut bg_b = 42.0 + (75.0 - 42.0) * t;

            let dh = ((px - hub_x).powi(2) + (py - hub_y).powi(2)).sqrt();
            if dh < 13.0 {
                let lift = (1.0 - dh / 13.0).powi(2) * 0.22;
                bg_r += 24.0 * lift;
                bg_g += 38.0 * lift;
                bg_b += 78.0 * lift;
            }

            blend(&mut hi, x, y, bg_r, bg_g, bg_b, aa_bg);

            // Subtle border glow (#38bdf8 -> #818cf8)
            let border_w = 1.45_f32;
            if dist > -border_w - 0.8 {
                let b_band = (1.0 - (dist + border_w * 0.55).abs() / (border_w * 0.65)).clamp(0.0, 1.0);
                let bt = ((px + py) / 62.0).clamp(0.0, 1.0);
                let br = 56.0 + (129.0 - 56.0) * bt;
                let bg = 189.0 + (140.0 - 189.0) * bt;
                let bb = 248.0;
                blend(&mut hi, x, y, br, bg, bb, b_band * 0.82 * aa_bg);
            }

            // Triangle edges connecting the 3 nodes
            for i in 0..3 {
                let (ax, ay, ar, ag, ab) = nodes[i];
                let (bx, by, br, bg, bb) = nodes[(i + 1) % 3];
                let d = dist_to_seg(px, py, ax, ay, bx, by);
                if d < edge_glow {
                    let abx = bx - ax;
                    let aby = by - ay;
                    let et = (((px - ax) * abx + (py - ay) * aby) / (abx * abx + aby * aby))
                        .clamp(0.0, 1.0);
                    let er = ar + (br - ar) * et;
                    let eg = ag + (bg - ag) * et;
                    let eb = ab + (bb - ab) * et;
                    let glow_a = (1.0 - d / edge_glow).powf(1.8) * 0.52;
                    blend(&mut hi, x, y, er, eg, eb, glow_a * aa_bg);
                    if d < edge_core {
                        let core_a = (1.0 - d / edge_core).clamp(0.0, 1.0) * 0.90;
                        blend(
                            &mut hi,
                            x,
                            y,
                            224.0 + (er - 224.0) * 0.35,
                            242.0 + (eg - 242.0) * 0.35,
                            255.0,
                            core_a * aa_bg,
                        );
                    }
                }
            }

            // Spokes to central hub
            for &(ax, ay, ar, ag, ab) in &nodes {
                let d = dist_to_seg(px, py, ax, ay, hub_x, hub_y);
                if d < spoke_glow {
                    let ga = (1.0 - d / spoke_glow).powf(1.8) * 0.48;
                    blend(
                        &mut hi,
                        x,
                        y,
                        (ar + 160.0) * 0.5,
                        (ag + 230.0) * 0.5,
                        (ab + 255.0) * 0.5,
                        ga * aa_bg,
                    );
                }
            }

            // Hub ambient halo
            if dh < 5.0 * small_boost {
                let ha = (1.0 - dh / (5.0 * small_boost)).powi(2) * 0.42;
                blend(&mut hi, x, y, 56.0, 189.0, 248.0, ha * aa_bg);
            }

            // Node outer glows
            for &(nx, ny, nr, ng, nb) in &nodes {
                let dn = ((px - nx).powi(2) + (py - ny).powi(2)).sqrt();
                if dn < node_glow {
                    let ga = (1.0 - dn / node_glow).powf(2.1) * 0.58;
                    blend(&mut hi, x, y, nr, ng, nb, ga * aa_bg);
                }
            }

            // Solid node spheres with specular highlight
            for &(nx, ny, nr, ng, nb) in &nodes {
                let dn = ((px - nx).powi(2) + (py - ny).powi(2)).sqrt();
                if dn < node_r + 0.8 {
                    let na = (node_r + 0.45 - dn).clamp(0.0, 1.0);
                    if na > 0.0 {
                        let shade = (1.0 - (dn / node_r) * 0.22).clamp(0.0, 1.0);
                        let sr = nr * shade;
                        let sg = ng * shade;
                        let sb = nb * shade;
                        let spec_d = ((px - (nx - node_r * 0.28)).powi(2)
                            + (py - (ny - node_r * 0.28)).powi(2))
                        .sqrt();
                        let spec = (1.0 - spec_d / (node_r * 0.65)).clamp(0.0, 1.0) * 0.55;
                        blend(
                            &mut hi,
                            x,
                            y,
                            sr + (255.0 - sr) * spec,
                            sg + (255.0 - sg) * spec,
                            sb + (255.0 - sb) * spec,
                            na * aa_bg,
                        );
                    }
                }
            }

            // Bright central white/cyan hub dot
            if dh < hub_r + 0.7 {
                let ca = (hub_r + 0.4 - dh).clamp(0.0, 1.0);
                if ca > 0.0 {
                    let ct = (dh / hub_r).clamp(0.0, 1.0);
                    blend(&mut hi, x, y, 255.0 - 70.0 * ct, 255.0 - 15.0 * ct, 255.0, ca * aa_bg);
                }
            }
        }
    }

    // Box-downsample 64x64 premultiplied -> 32x32 straight RGBA
    let mut rgba = vec![0u8; W * H * 4];
    let inv_area = 1.0 / (SS * SS) as f32;
    for y in 0..H {
        for x in 0..W {
            let mut pr = 0.0_f32;
            let mut pg = 0.0_f32;
            let mut pb = 0.0_f32;
            let mut pa = 0.0_f32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let idx = ((y * SS + sy) * SW + (x * SS + sx)) * 4;
                    pr += hi[idx];
                    pg += hi[idx + 1];
                    pb += hi[idx + 2];
                    pa += hi[idx + 3];
                }
            }
            pr *= inv_area;
            pg *= inv_area;
            pb *= inv_area;
            pa *= inv_area;

            let out_idx = (y * W + x) * 4;
            if pa > 1e-5 {
                rgba[out_idx] = ((pr / pa).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[out_idx + 1] = ((pg / pa).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[out_idx + 2] = ((pb / pa).clamp(0.0, 1.0) * 255.0).round() as u8;
                rgba[out_idx + 3] = (pa.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }

    (rgba, W as u32, H as u32)
}

pub fn load_window_icon() -> Option<WindowIcon> {
    let (rgba, w, h) = rgba_icon_32();
    WindowIcon::from_rgba(rgba, w, h).ok()
}

pub fn load_tray_icon() -> Option<TrayIcon> {
    let (rgba, w, h) = rgba_icon_32();
    TrayIcon::from_rgba(rgba, w, h).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_icon_32_has_valid_size_alpha_and_transparent_corners() {
        let (rgba, w, h) = rgba_icon_32();
        assert_eq!(w, 32);
        assert_eq!(h, 32);
        assert_eq!(rgba.len(), 32 * 32 * 4);

        // Corners of the rounded-square badge must be transparent
        assert_eq!(rgba[3], 0); // top-left
        assert_eq!(rgba[(31) * 4 + 3], 0); // top-right
        assert_eq!(rgba[(31 * 32) * 4 + 3], 0); // bottom-left
        assert_eq!(rgba[(31 * 32 + 31) * 4 + 3], 0); // bottom-right

        // Center area must be opaque
        assert!(rgba[(15 * 32 + 16) * 4 + 3] > 240);
    }
}
