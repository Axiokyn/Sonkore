// SPDX-License-Identifier: GPL-3.0-or-later
//! Small designs, compiled and run by the engine without a screen: that the
//! compiler understands them and that they end up where they have to.

use sonkore_gui::api::Part;
use sonkore_gui::platform::{MouseButton, WindowEvent};
use sonkore_gui::{AnyRows, LogicalPosition, RowList, SharedText, Slot, Window, api, graph, tree, unit};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder of its own, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new(design: &str, po: &str) -> Folder {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let n = NUMBER.fetch_add(1, Ordering::Relaxed);
        let f = std::env::temp_dir().join(format!("sonkore-design-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("main.ui"), design).unwrap();
        std::fs::write(f.join("es.po"), po).unwrap();
        Folder(f)
    }
    fn compile(&self) -> Result<sonkore_gui_build::encode::Encoded, String> {
        sonkore_gui_build::compile(&self.0.join("main.ui"), &self.0).map(|x| x.0)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A window of a design. Each test has a thread, and the interface is one
/// for each thread.
struct Shown {
    window: Rc<Window>,
    root: Part,
    api: String,
}

/// Shows `export component Main is Window { … }` 400 x 300.
fn show(design: &str) -> Shown {
    show_with(design, "")
}

fn show_with(design: &str, po: &str) -> Shown {
    let f = Folder::new(design, po);
    let done = f.compile().unwrap_or_else(|e| panic!("{e}"));
    let bytes: Vec<u8> = done.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    unit::load(bytes.leak(), &[]);
    let window = Window::new(0);
    window.resize([400, 300], 1.0);
    window.set_awake(true);
    let s = Shown { root: api::root(&window), window, api: done.api };
    s.settle();
    s
}

impl Shown {
    fn settle(&self) {
        tree::settle();
        tree::run_changes();
        self.window.prepare();
    }

    /// Where the app finds something of the window.
    fn slot(&self, what: &str) -> u32 {
        let start = self.api.find(&format!("fn {what}(")).unwrap_or_else(|| panic!("no {what} in {}", self.api));
        let rest = &self.api[start..];
        let call = rest.find("self.0.").expect("it asks for its slot");
        let rest = &rest[call..];
        let digits = &rest[rest.find('(').unwrap() + 1..];
        digits[..digits.find(|c: char| !c.is_ascii_digit()).unwrap()].parse().unwrap()
    }
    fn get<T: Slot>(&self, name: &str) -> T {
        self.root.get(self.slot(&format!("get_{name}")))
    }
    fn set<T: Slot>(&self, name: &str, value: T) {
        self.root.set(self.slot(&format!("set_{name}")), value);
        self.settle();
    }
    fn num(&self, name: &str) -> f32 {
        self.get(name)
    }
    fn text(&self, name: &str) -> String {
        self.get::<SharedText>(name).to_string()
    }
    fn click(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        let button = MouseButton::Left;
        self.window.tell_event(WindowEvent::MouseMoved { position });
        self.window.tell_event(WindowEvent::MousePressed { position, button });
        self.window.tell_event(WindowEvent::MouseReleased { position, button });
        self.settle();
    }
    fn later(&self, ms: u64) {
        graph::advance(graph::now() + ms * 1_000_000);
        graph::tick();
        self.settle();
    }
}

fn window(inside: &str) -> String {
    format!("export component Main is Window {{ background: white; {inside} }}")
}

/// What it says of a design that is wrong.
fn mistake(design: &str) -> String {
    let f = Folder::new(design, "");
    let e = f.compile().err().unwrap_or_else(|| panic!("nothing wrong with {design}"));
    let file = format!("{}:", f.0.join("main.ui").display());
    e.strip_prefix(&file).unwrap_or_else(|| panic!("where is it? {e}")).to_string()
}

#[test]
fn sizes_and_places_nobody_says() {
    let s = show(&window(
        "a := Box { b := Box { width: 50%; height: 20px; } }
         c := Box { x: 7px; width: 10px; height: 100%; }
         shown <length> aw: a.width; shown <length> ah: a.height;
         shown <length> bw: b.width; shown <length> bx: b.x; shown <length> by: b.y;
         shown <length> cx: c.x; shown <length> cy: c.y; shown <length> ch: c.height;",
    ));
    // All of it; and in the middle, if it is smaller.
    assert_eq!([s.num("aw"), s.num("ah")], [400.0, 300.0]);
    assert_eq!([s.num("bw"), s.num("bx"), s.num("by")], [200.0, 100.0, 140.0]);
    assert_eq!([s.num("cx"), s.num("cy"), s.num("ch")], [7.0, 0.0, 300.0]);
    s.window.resize([200, 100], 1.0);
    s.settle();
    assert_eq!([s.num("bw"), s.num("bx"), s.num("by")], [100.0, 50.0, 40.0]);
}

#[test]
fn a_row_shares_what_is_left() {
    let s = show(&window(
        "given <bool> more;
         Across {
             padding: 10px; padding-left: 20px; spacing: 5px;
             a := Box { width: 50px; }
             if root.more: Box { width: 45px; }
             b := Box { grow-across: 1; }
             c := Box { grow-across: 3; min-width: 20px; max-height: 40px; }
         }
         shown <length> ax: a.x; shown <length> aw: a.width; shown <length> ah: a.height;
         shown <length> bx: b.x; shown <length> bw: b.width;
         shown <length> cw: c.width; shown <length> ch: c.height; shown <length> cy: c.y;",
    ));
    assert_eq!([s.num("ax"), s.num("aw"), s.num("ah")], [20.0, 50.0, 280.0]);
    // 400 less 30 of padding, 10 between them, the first one and the 20 the
    // last one always has: 290, one part of four and three.
    assert_eq!([s.num("bx"), s.num("bw"), s.num("cw")], [75.0, 72.5, 237.5]);
    assert_eq!([s.num("ch"), s.num("cy")], [40.0, 10.0]);
    s.set("more", true);
    assert_eq!([s.num("bx"), s.num("bw"), s.num("cw")], [125.0, 60.0, 200.0]);
}

#[test]
fn a_component_is_as_big_as_what_is_inside() {
    let s = show(
        "component Card is Box {
             given <length> gap: 4px;
             Down { padding: root.gap; spacing: root.gap; @inside }
         }
         export component Main is Window {
             background: white;
             Down {
                 align: start;
                 a := Card { Box { height: 10px; } Box { height: 20px; } }
                 b := Card { gap: 1px; Box { height: 10px; } }
             }
             shown <length> ah: a.height; shown <length> by: b.y; shown <length> bh: b.height;
         }",
    );
    assert_eq!([s.num("ah"), s.num("by"), s.num("bh")], [42.0, 42.0, 12.0]);
}

#[test]
fn the_same_worked_out_before_and_while_running() {
    // Each one with a number the compiler knows and with one only known later.
    let list = [
        ("float", "V * 2 + 1 / 4"),
        ("float", "-V - 2.5"),
        ("float", "max(V, 2, 9) - min(V, -1)"),
        ("float", "clamp(V, 0, 1) + abs(-V)"),
        ("float", "mod(V * 7, 4) + pow(V, 2)"),
        ("float", "round(V / 2) + floor(V / 2) + ceil(V / 2)"),
        ("int", "V / 2"),
        ("int", "round(V * 1.4)"),
        ("float", "V > 2 && !(V >= 4) ? 10 : 20"),
        ("float", "V == 3 || V < 1 ? 1 : V != 2 ? 5 : 6"),
        ("length", "V * 1px + 3px"),
        ("float", "(V * 9px) / 2px"),
        ("float", "0.1 + V * 0.2"),
    ];
    let mut inside = String::from("given <float> seen: 3;");
    for (i, (ty, e)) in list.iter().enumerate() {
        inside += &format!("shown <{ty}> a{i}: {};", e.replace('V', "3"));
        inside += &format!("shown <{ty}> b{i}: {};", e.replace('V', "root.seen"));
    }
    inside += r#"shown <string> ta: "n" + 3 + "/" + 1.5; shown <string> tb: "n" + root.seen + "/" + 1.5;"#;
    let s = show(&window(&inside));
    for (i, (ty, e)) in list.iter().enumerate() {
        let get = |n: &str| if *ty == "int" { s.get::<i32>(n) as f32 } else { s.num(n) };
        assert_eq!(get(&format!("a{i}")), get(&format!("b{i}")), "{e}");
    }
    assert_eq!([s.num("a0"), s.num("a1"), s.num("a8")], [6.25, -5.5, 10.0]);
    assert_eq!([s.text("ta"), s.text("tb")], ["n3/1.5", "n3/1.5"]);
}

#[test]
fn a_list_only_has_the_rows_in_sight() {
    let s = show(
        "component LongList is Mover {}
         export component Main is Window {
             background: white;
             given <[string]> rows;
             shared <int> made; shared <int> clicked: -1;
             list := LongList {
                 for r[i] in root.rows: Touch {
                     height: 30px;
                     init => { root.made += 1; }
                     clicked => { root.clicked = i; }
                 }
             }
             shown <length> tall: list.content-height;
             public function go(y: length) { list.content-y = y; }
             shown <length> down: list.content-y;
         }",
    );
    let rows: Vec<SharedText> = (0..10_000).map(|i| i.to_string().into()).collect();
    s.set("rows", AnyRows::new(RowList::from(rows)));
    assert_eq!(s.num("tall"), 300_000.0);
    assert!(s.get::<i32>("made") <= 12, "{} rows for 300 px", s.get::<i32>("made"));
    s.click(10.0, 65.0);
    assert_eq!(s.get::<i32>("clicked"), 2);
    let at = s.api.find("self.0.run(").unwrap() + "self.0.run(".len();
    let mut numbers = s.api[at..].split(',').map(|n| n.trim().parse::<u32>().unwrap_or(0));
    let (inst, code) = (numbers.next().unwrap(), numbers.next().unwrap());
    s.root.run::<()>(inst, code, &[(-150_000.0f32).into_value()]);
    s.settle();
    s.click(10.0, 65.0);
    assert_eq!((s.get::<i32>("clicked"), s.num("down")), (5002, -150_000.0));
    assert!(s.get::<i32>("made") <= 24);
}

#[test]
fn two_properties_that_are_one() {
    let s = show(
        "component Switch is Touch {
             shared <bool> on;
             clicked => { root.on = !root.on; }
         }
         export component Main is Window {
             background: white;
             shared <bool> lit: true; shared <int> times;
             changed lit => { root.times += 1; }
             Switch { on <-> root.lit; }
         }",
    );
    assert!(s.get::<bool>("lit"));
    s.click(5.0, 5.0);
    assert_eq!((s.get::<bool>("lit"), s.get::<i32>("times")), (false, 1));
    s.set("lit", true);
    s.click(5.0, 5.0);
    assert_eq!((s.get::<bool>("lit"), s.get::<i32>("times")), (false, 3));
}

#[test]
fn what_is_outside_wins_and_each_one_has_its_own() {
    let s = show(
        "component Base is Box { given <int> n: 1; shown <int> twice: root.n * 2; }
         component Middle is Base { n: 5; }
         export component Main is Window {
             background: white;
             given <int> given: 9;
             a := Base {} b := Middle {} c := Middle { n: 7; } d := Middle { n: root.given; }
             shown <string> all: a.twice + \" \" + b.twice + \" \" + c.twice + \" \" + d.twice;
         }",
    );
    assert_eq!(s.text("all"), "2 10 14 18");
    s.set("given", 4);
    assert_eq!(s.text("all"), "2 10 14 8");
}

#[test]
fn a_popup_opens_and_closes() {
    let s = show(&window(
        "shared <int> picked;
         menu := Popup {
             x: 20px; y: 100px; width: 80px; height: 40px;
             Touch { clicked => { root.picked += 1; menu.close(); } }
         }
         Touch { height: 50px; y: 0px; clicked => { menu.show(); } }
         shown <bool> open: menu.is-shown;",
    ));
    assert!(!s.get::<bool>("open"));
    s.click(30.0, 110.0);
    assert_eq!((s.get::<i32>("picked"), s.get::<bool>("open")), (0, false));
    s.click(30.0, 10.0);
    assert!(s.get::<bool>("open"));
    s.click(30.0, 110.0);
    assert_eq!((s.get::<i32>("picked"), s.get::<bool>("open")), (1, false));
}

#[test]
fn what_is_animated_gets_there_little_by_little() {
    let s = show(&window(
        "given <bool> far;
         shown <length> way: far ? 100px : 0px;
         animate way { duration: 200ms; }",
    ));
    s.later(1000);
    assert_eq!(s.num("way"), 0.0);
    s.set("far", true);
    s.num("way");
    s.later(100);
    let half = s.num("way");
    assert!(half > 1.0 && half < 99.0, "{half}");
    s.later(150);
    assert_eq!(s.num("way"), 100.0);
}

#[test]
fn texts_in_another_language() {
    let po = "msgctxt \"Main\"\nmsgid \"{0} of {1}\"\nmsgstr \"de {1}, {0}\"\n\nmsgctxt \"Other\"\nmsgid \"Yes\"\nmsgstr \"Sí\"\n";
    let s = show_with(
        &window(
            "given <int> n: 3;
             shown <string> a: @say(\"{0} of {1}\", root.n, 8); shown <string> b: @say(\"Other\" => \"Yes\");
             shown <string> c: @say(\"Yes\");",
        ),
        po,
    );
    assert_eq!([s.text("a"), s.text("b"), s.text("c")], ["3 of 8", "Yes", "Yes"]);
    assert!(unit::select_language("es"));
    assert_eq!([s.text("a"), s.text("b"), s.text("c")], ["de 8, 3", "Sí", "Yes"]);
}

#[test]
fn mistakes_say_where() {
    let all = [
        ("Box { colour: red; }", "Box has no colour"),
        ("Rectangel { }", "there is no element Rectangel"),
        ("Text { text: \"a\"; }", "it has no color"),
        ("own <int> a: b;", "there is no b here"),
        ("own <int> a: \"x\" * 2;", "“*” with string"),
        ("own <length> a: 5;", "this is float, not length"),
        ("own <int> a: 1 @ 2;", "“;”"),
        ("Across { Box { x: 5px; } }", "the layout around already says its x"),
        ("Across { Box { width: 50%; } }", "a part of what is around"),
        ("states [ a when true: { } ]", "“states” is not supported"),
        ("a := Box {} a := Box {}", "there is another a"),
        ("Image { source: @picture(\"none.svg\"); }", "there is no picture"),
        ("Touch { clicked => { nothing(); } }", "there is no nothing here"),
        ("Timer { interval: 5px; }", "this is length, not duration"),
    ];
    for (inside, what) in all {
        let e = mistake(&format!("export component Main is Window {{\n    background: white;\n    {inside}\n}}"));
        assert!(e.contains(what), "{inside}: {e}");
        assert!(e.starts_with("3:") || e.starts_with("4:"), "{inside}: {e}");
    }
    assert!(
        mistake("component A { A { } } export component Main is Window { background: white; A { } }")
            .contains("itself inside")
    );
    assert!(mistake("export component Main is Window { }").contains("it has no background"));
    assert!(mistake("export component Main is Box { }").contains("not a window"));
}
