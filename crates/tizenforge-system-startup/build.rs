//! Draws the logo SVG into a raster, so that the app needs no SVG renderer.
/// Gives the parts of `assets/logo.svg`, each with its path, its color, and the place and scale of its SVG group.
fn parts(svg: &str) -> Vec<(String, [f32; 3], [f32; 2], f32)> {
    let anvil = between(svg, "fill=\"#FF591A\"><path d=\"", "\"");
    let mut parts = vec![(anvil.to_string(), rgb(0xFF591A), [-2.0, -15.0], 1.45)];
    let mut rest = svg;
    while let Some(start) = rest.find("<path transform=\"translate(") {
        rest = &rest[start + 27..];
        let x: f32 = rest[..rest.find(' ').unwrap()].parse().unwrap();
        let d = between(rest, "d=\"", "\"");
        parts.push((d.to_string(), rgb(0xF6F4ED), [101.0 + x, 5.0], 1.0));
    }
    assert_eq!(parts.len(), 11, "the logo has the anvil and ten letters");
    parts
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let from = text.find(start).unwrap_or_else(|| panic!("no {start}")) + start.len();
    &text[from..from + text[from..].find(end).unwrap()]
}

fn rgb(value: u32) -> [f32; 3] {
    [(value >> 16) as f32 / 255.0, ((value >> 8) & 255) as f32 / 255.0, (value & 255) as f32 / 255.0]
}

trait Sink {
    fn begin(&mut self, x: f32, y: f32);
    fn line(&mut self, x: f32, y: f32);
    fn quad(&mut self, a: [f32; 2], x: f32, y: f32);
    fn cubic(&mut self, a: [f32; 2], b: [f32; 2], x: f32, y: f32);
    fn close(&mut self);
}

impl Sink for tiny_skia::PathBuilder {
    fn begin(&mut self, x: f32, y: f32) {
        self.move_to(x, y);
    }
    fn line(&mut self, x: f32, y: f32) {
        self.line_to(x, y);
    }
    fn quad(&mut self, a: [f32; 2], x: f32, y: f32) {
        self.quad_to(a[0], a[1], x, y);
    }
    fn cubic(&mut self, a: [f32; 2], b: [f32; 2], x: f32, y: f32) {
        self.cubic_to(a[0], a[1], b[0], b[1], x, y);
    }
    fn close(&mut self) {
        tiny_skia::PathBuilder::close(self);
    }
}

/// Reads the absolute commands M, L, H, V, Q, C and Z, the only ones in the logo.
fn read(d: &str, offset: [f32; 2], scale: f32, builder: &mut impl Sink) {
    let mut tokens = Vec::new();
    let mut number = String::new();
    for c in d.chars() {
        if c.is_ascii_alphabetic() || c == ' ' || c == ',' {
            if !number.is_empty() {
                tokens.push(std::mem::take(&mut number));
            }
            if c.is_ascii_alphabetic() {
                tokens.push(c.to_string());
            }
        } else {
            number.push(c);
        }
    }
    if !number.is_empty() {
        tokens.push(number);
    }
    let map = |x: f32, y: f32| [offset[0] + x * scale, offset[1] + y * scale];
    let (mut x, mut y) = (0.0, 0.0);
    let mut i = 0;
    let next = |i: &mut usize| -> f32 {
        *i += 1;
        tokens[*i - 1].parse().unwrap()
    };
    let mut command = String::new();
    while i < tokens.len() {
        if tokens[i].chars().all(|c| c.is_ascii_alphabetic()) {
            command = tokens[i].clone();
            i += 1;
        }
        match command.as_str() {
            "M" => {
                (x, y) = (next(&mut i), next(&mut i));
                let [px, py] = map(x, y);
                builder.begin(px, py);
                command = "L".into();
            }
            "L" => {
                (x, y) = (next(&mut i), next(&mut i));
                let [px, py] = map(x, y);
                builder.line(px, py);
            }
            "H" => {
                x = next(&mut i);
                let [px, py] = map(x, y);
                builder.line(px, py);
            }
            "V" => {
                y = next(&mut i);
                let [px, py] = map(x, y);
                builder.line(px, py);
            }
            "Q" => {
                let (cx, cy) = (next(&mut i), next(&mut i));
                (x, y) = (next(&mut i), next(&mut i));
                let [px, py] = map(x, y);
                builder.quad(map(cx, cy), px, py);
            }
            "C" => {
                let (ax, ay, bx, by) = (next(&mut i), next(&mut i), next(&mut i), next(&mut i));
                (x, y) = (next(&mut i), next(&mut i));
                let [px, py] = map(x, y);
                builder.cubic(map(ax, ay), map(bx, by), px, py);
            }
            "Z" => builder.close(),
            other => panic!("the logo has the unknown command {other}"),
        }
    }
}

/// The logo on black at 2 pixels for each unit, as BGRA rows for an AR24 framebuffer.
fn raster(parts: &[(String, [f32; 3], [f32; 2], f32)]) {
    let mut pixmap = tiny_skia::Pixmap::new(528 * 2, 80 * 2).unwrap();
    pixmap.fill(tiny_skia::Color::BLACK);
    for (d, color, offset, scale) in parts {
        let mut builder = tiny_skia::PathBuilder::new();
        read(d, *offset, *scale, &mut builder);
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(tiny_skia::Color::from_rgba(color[0], color[1], color[2], 1.0).unwrap());
        paint.anti_alias = true;
        let transform = tiny_skia::Transform::from_scale(2.0, 2.0);
        pixmap.fill_path(&builder.finish().unwrap(), &paint, tiny_skia::FillRule::EvenOdd, transform, None);
    }
    let bgra: Vec<u8> = pixmap.data().chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("logo.bgra"), bgra).unwrap();
}

fn main() {
    println!("cargo::rerun-if-changed=assets/logo.svg");
    let svg = std::fs::read_to_string("assets/logo.svg").unwrap();
    raster(&parts(&svg));
}
