//! Paints the windows without a screen: shot <folder> <width>x<height> <scale>...
//! One PAM file per window and scale (tools/gui-diff.py compares two folders).
mod common;
use sonkore_gui::{graph, tree, unit, window::Window};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let size: Vec<f32> = args[1].split('x').map(|v| v.parse().unwrap()).collect();
    common::load();
    // LANGUAGE=es.
    unit::select_language(&std::env::var("LANGUAGE").unwrap_or_default());
    for i in 0..unit::unit().unit.windows.len() {
        for scale in &args[2..] {
            let s: f32 = scale.parse().unwrap();
            let [w, h] = [size[0], size[1]].map(|v| (v * s).round() as i32);
            let window = Window::new(i);
            let name = window.tree.borrow().as_ref().unwrap().def.name.clone();
            window.resize([w, h], s);
            window.set_awake(true);
            let mut pixels = vec![0; (w * h) as usize];
            let t = Instant::now();
            let region = window.prepare();
            let prepared = t.elapsed();
            window.paint(&mut pixels, w as usize, &region);
            println!("{name} {scale}: prepared {prepared:?}, painted {:?}", t.elapsed() - prepared);
            // Everything still, and painted again whole.
            graph::advance(graph::now() + 3_000_000_000);
            graph::tick();
            tree::settle();
            window.resize([w, h], s);
            let t = Instant::now();
            let region = window.prepare();
            let prepared = t.elapsed();
            window.paint(&mut pixels, w as usize, &region);
            println!("   again: prepared {prepared:?}, painted {:?}", t.elapsed() - prepared);
            let mut out =
                format!("P7\nWIDTH {w}\nHEIGHT {h}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n").into_bytes();
            out.extend(pixels.iter().flat_map(|p| {
                let [b, g, r, a] = p.to_le_bytes();
                [r, g, b, a]
            }));
            std::fs::write(format!("{}/{name}-{scale}.pam", args[0]), out).unwrap();
        }
    }
}
