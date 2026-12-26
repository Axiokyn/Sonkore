//! Creates every window of target/ui.bin, without a screen, and says how long
//! it takes and what is in them.
mod common;
use sonkore_gui::{graph, tree, unit, value::Value, window::Window};
use std::time::Instant;

fn main() {
    let t = Instant::now();
    common::load();
    println!("loaded in {:?}", t.elapsed());
    let show = std::env::args().any(|a| a == "all");
    for i in 0..unit::unit().unit.windows.len() {
        let t = Instant::now();
        let before = graph::count();
        let w = Window::new(i);
        let made = t.elapsed();
        let root = w.tree.borrow().clone().unwrap();
        w.set_awake(true);
        let rows = t.elapsed();
        tree::settle();
        let settled = t.elapsed();
        let mut trees = 0;
        let mut elements = 0;
        fn walk(t: &std::rc::Rc<tree::Tree>, f: &mut dyn FnMut(&std::rc::Rc<tree::Tree>)) {
            f(t);
            for i in 0..t.def.reps.len() as u32 {
                t.each_row(i, |t| walk(t, f));
            }
        }
        let g = Instant::now();
        walk(&root, &mut |t| {
            trees += 1;
            elements += t.def.nodes.len();
            for n in 0..t.def.nodes.len() as u32 {
                if t.node(n).class != 255 {
                    t.geometry(n);
                }
            }
        });
        println!(
            "{}: made {made:?}, rows {rows:?}, settled {settled:?}, geometry {:?}; {trees} trees, {elements} elements, nodes {:?} -> {:?}, size {:?}",
            root.def.name,
            g.elapsed(),
            before,
            graph::count(),
            root.geometry(0)
        );
        if show {
            walk(&root, &mut |t| {
                println!("{} (depth {})", t.def.name, t.depth);
                for (i, _) in t.def.slots.iter().enumerate() {
                    let v = graph::get(t.base + i as u32);
                    if v != Value::Void {
                        println!("  {i} {v:?}");
                    }
                }
            });
        }
        drop(root);
        drop(w);
        println!("  after closing: {:?}", graph::count());
    }
}
