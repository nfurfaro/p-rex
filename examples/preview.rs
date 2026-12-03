//! Render dial frames to PNG for design review: `cargo run --release --example preview -- OUT_DIR`
use pom::core::{Mode, Phase};
use pom::render::{render, Fonts, Rgb, Scene, Theme};
use std::time::Instant;

fn main() {
    let out = std::env::args().nth(1).expect("usage: preview OUT_DIR");
    std::fs::create_dir_all(&out).unwrap();
    let fonts = Fonts::load().unwrap();
    let dark = Theme { fg: Rgb::hex(0xE6E6EA), bg: Rgb::hex(0x16161C) };
    let light = Theme { fg: Rgb::hex(0x1C1C22), bg: Rgb::hex(0xFAFAF7) };
    let scenes = [
        ("running_focus", Mode::Running, Phase::Focus, 0.62, "15:31", "Focus", "", 2),
        ("paused_focus", Mode::Paused, Phase::Focus, 0.40, "10:02", "Paused", "", 1),
        ("idle_focus", Mode::Idle, Phase::Focus, 1.0, "25:00", "Focus", "space to start", 0),
        ("running_short", Mode::Running, Phase::ShortBreak, 0.33, "01:41", "Short break", "", 3),
        ("running_long", Mode::Running, Phase::LongBreak, 0.85, "12:44", "Long break", "", 4),
        ("complete_focus", Mode::Complete, Phase::Focus, 1.0, "00:00", "Focus complete", "short break next", 3),
    ];
    let size = 720;
    for (name, mode, phase, arc, clock, label, sub, done) in scenes {
        for (tname, theme) in [("dark", dark), ("light", light)] {
            let scene = Scene { mode, phase, arc, clock: clock.into(), label: label.into(), sub: sub.into(), set_done: done, long_every: 4, pulse: 0.5 };
            let t = Instant::now();
            let rgba = render(&scene, size, size, theme, &fonts);
            let dt = t.elapsed();
            // Composite onto the theme background so the PNG shows what the pane shows.
            let (br, bg, bb) = theme.bg.to_u8();
            let mut flat = Vec::with_capacity(size * size * 3);
            for p in rgba.chunks(4) {
                let a = p[3] as f32 / 255.0;
                for (k, b) in [br, bg, bb].iter().enumerate() {
                    flat.push((p[k] as f32 * a + *b as f32 * (1.0 - a)).round() as u8);
                }
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut z, &rgba).unwrap();
            let zl = z.finish().unwrap().len();
            let path = format!("{out}/{name}_{tname}.png");
            let f = std::fs::File::create(&path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), size as u32, size as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header().unwrap().write_image_data(&flat).unwrap();
            let t2 = Instant::now();
            let mut pngbuf = Vec::new();
            {
                let mut e = png::Encoder::new(&mut pngbuf, size as u32, size as u32);
                e.set_color(png::ColorType::Rgba);
                e.set_compression(png::Compression::Balanced);
                e.set_filter(png::Filter::Adaptive);
                e.write_header().unwrap().write_image_data(&rgba).unwrap();
            }
            println!("{name}_{tname}: render {:?}, zlib {} KiB, png {} KiB in {:?}", dt, zl / 1024, pngbuf.len() / 1024, t2.elapsed());
        }
    }
}
