//! What a screen reader is told of a window: the texts that are seen and the
//! fields that are written, with their caret. Nothing is done until one asks.

use super::{Place, Task};
use crate::defs::REPEATER;
use crate::defs::item::{self, input as field, text, window as win};
use crate::input::{Held, Item, Reason};
use crate::tree::Tree;
use crate::value::Value;
use crate::window::Window;
use accesskit::{
    Action, ActionData, ActionRequest, Node, NodeId, Role, TextPosition, TextSelection, TreeId, TreeInfo, TreeUpdate,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};

const ROOT: NodeId = NodeId(1);
/// Things that move are told so many times a second.
const EVERY: Duration = Duration::from_millis(200);
/// The letters of a field are an element inside it.
const LETTERS: u64 = 1 << 62;

impl From<accesskit_winit::Event> for Task {
    fn from(e: accesskit_winit::Event) -> Self {
        Task::Access(e)
    }
}

pub struct Access {
    adapter: accesskit_winit::Adapter,
    /// Someone listens.
    on: bool,
    /// Something was painted since the last time.
    old: bool,
    last: Option<Instant>,
    told: HashMap<NodeId, Node>,
    focus: NodeId,
    who: HashMap<NodeId, Held>,
}

impl Access {
    /// Before the window is shown.
    pub fn new(l: &ActiveEventLoop, n: &winit::window::Window, proxy: EventLoopProxy<Task>) -> Self {
        Self {
            adapter: accesskit_winit::Adapter::with_event_loop_proxy(l, n, proxy),
            on: false,
            old: false,
            last: None,
            told: HashMap::new(),
            focus: ROOT,
            who: HashMap::new(),
        }
    }

    pub fn window_event(&mut self, n: &winit::window::Window, e: &winit::event::WindowEvent) {
        self.adapter.process_event(n, e);
    }

    pub fn painted(&mut self) {
        self.old = self.on;
    }

    /// Tells what changed, if it is time to. When it will be.
    pub fn tell(&mut self, w: &Rc<Window>) -> Option<Instant> {
        if !self.old {
            return None;
        }
        let (now, at) = (Instant::now(), self.last.map(|t| t + EVERY));
        if at.is_some_and(|at| at > now) {
            return at;
        }
        self.send(w, false);
        None
    }

    fn send(&mut self, w: &Rc<Window>, all: bool) {
        (self.old, self.last) = (false, Some(Instant::now()));
        let mut seen = Seen { window: w, scale: w.scale(), nodes: Vec::new(), who: HashMap::new() };
        let children = seen.window();
        let mut root = Node::new(Role::Window);
        if let Some(t) = &*w.tree.borrow() {
            root.set_label(t.string(0, win::TITLE).as_str());
        }
        let [width, height] = w.pixels();
        root.set_bounds(accesskit::Rect { x0: 0.0, y0: 0.0, x1: width as f64, y1: height as f64 });
        root.set_children(children);
        seen.nodes.push((ROOT, root));
        let focus = w.focused().map(|i| id(&i.tree, i.node)).filter(|i| seen.who.contains_key(i)).unwrap_or(ROOT);
        self.who = seen.who;
        let now: HashMap<_, _> = seen.nodes.iter().cloned().collect();
        let nodes: Vec<_> = seen.nodes.into_iter().filter(|(i, n)| all || self.told.get(i) != Some(n)).collect();
        if !all && nodes.is_empty() && focus == self.focus {
            return;
        }
        (self.told, self.focus) = (now, focus);
        let tree = all.then(|| {
            let mut t = TreeInfo::new(ROOT);
            t.toolkit_name = Some("sonkore-gui".into());
            t.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
            t
        });
        self.adapter.update_if_active(|| TreeUpdate { nodes, tree, tree_id: TreeId::ROOT, focus });
    }

    fn start(&mut self, w: &Rc<Window>) {
        self.on = true;
        self.send(w, true);
    }
}

/// What a screen reader wants of a window.
pub fn event(p: &Place, w: &Rc<Window>, e: accesskit_winit::WindowEvent) {
    use accesskit_winit::WindowEvent as E;
    let mut access = p.access.borrow_mut();
    let Some(a) = &mut *access else { return };
    match e {
        E::InitialTreeRequested => a.start(w),
        E::AccessibilityDeactivated => {
            a.on = false;
            a.old = false;
            a.told.clear();
            a.who.clear();
        }
        E::ActionRequested(r) => {
            let who = a.who.get(&r.target_node).and_then(Held::get);
            drop(access);
            if let Some(i) = who {
                act(w, &i, r);
            }
        }
    }
}

fn act(w: &Rc<Window>, i: &Item, r: ActionRequest) {
    if i.tree.node(i.node).class != item::FIELD || !i.tree.flag(i.node, field::ENABLED) {
        return;
    }
    match (r.action, r.data) {
        (Action::Focus | Action::Click, _) => w.set_focus(i, true, Reason::Click),
        (Action::SetValue, Some(ActionData::Value(v))) if !i.tree.flag(i.node, field::READ_ONLY) => {
            i.tree.set(i.node, field::TEXT, Value::Str((&*v).into()));
            i.tree.call(i.node, field::EDITED, &[]);
        }
        (Action::SetTextSelection, Some(ActionData::SetTextSelection(s))) => {
            let t = i.tree.string(i.node, field::TEXT);
            let byte = |p: TextPosition| t.graphemes(true).take(p.character_index).map(str::len).sum::<usize>() as i32;
            crate::field::select(w, i, byte(s.anchor), byte(s.focus));
        }
        _ => {}
    }
}

/// The one of an element. A tree that comes takes the numbers of one that
/// went: then it is told as a change of the old one.
fn id(t: &Tree, node: u32) -> NodeId {
    NodeId(((t.base as u64 + 1) << 20) | node as u64)
}

struct Seen<'a> {
    window: &'a Rc<Window>,
    scale: f32,
    nodes: Vec<(NodeId, Node)>,
    who: HashMap<NodeId, Held>,
}

impl Seen<'_> {
    fn window(&mut self) -> Vec<NodeId> {
        let mut out = Vec::new();
        let first = self.window.tree.borrow().clone();
        let popups: Vec<_> = self.window.popups.borrow().iter().map(|p| (p.tree.clone(), p.at.get())).collect();
        for (t, at) in first.map(|t| (t, [0.0; 2])).into_iter().chain(popups) {
            self.element(&t, 0, at, &mut out);
        }
        out
    }

    fn element(&mut self, t: &Rc<Tree>, node: u32, at: [f32; 2], out: &mut Vec<NodeId>) {
        let def = t.node(node);
        if def.class == REPEATER {
            return t.each_row(def.geom, |row| self.element(row, 0, at, out));
        }
        let g = t.geometry(node);
        let at = [at[0] + g[0], at[1] + g[1]];
        let visible = !t.places[node as usize].borrow().is_hidden();
        let made = match def.class {
            item::TEXT if visible => {
                let s = t.string(node, text::TEXT);
                (!s.trim().is_empty()).then(|| {
                    let mut n = Node::new(Role::Label);
                    n.set_value(s.as_str());
                    n
                })
            }
            item::FIELD if visible => Some(self.field(t, node)),
            _ => None,
        };
        if let Some(mut n) = made {
            let [x, y, w, h] = [at[0], at[1], g[2], g[3]].map(|v| (v * self.scale) as f64);
            n.set_bounds(accesskit::Rect { x0: x, y0: y, x1: x + w, y1: y + h });
            let me = id(t, node);
            self.who.insert(me, Held::new(t, node));
            self.nodes.push((me, n));
            out.push(me);
        }
        let mut i = node + 1;
        while i < def.end {
            self.element(t, i, at, out);
            i = t.node(i).end;
        }
    }

    fn field(&mut self, t: &Rc<Tree>, node: u32) -> Node {
        let one_line = t.flag(node, field::SINGLE_LINE);
        let mut n = Node::new(if one_line { Role::TextInput } else { Role::MultilineTextInput });
        if !t.flag(node, field::ENABLED) {
            n.set_disabled();
        } else {
            n.add_action(Action::Focus);
            if t.flag(node, field::READ_ONLY) {
                n.set_read_only();
            } else {
                n.add_action(Action::SetValue);
            }
        }
        let s = t.string(node, field::TEXT);
        n.set_value(s.as_str());
        if one_line {
            let me = NodeId(id(t, node).0 | LETTERS);
            let mut run = Node::new(Role::TextRun);
            run.set_value(s.as_str());
            let sizes: Vec<u8> = s.graphemes(true).map(|g| g.len().min(255) as u8).collect();
            let place = |byte: usize| s[..byte.min(s.len())].graphemes(true).count();
            let words: Vec<u8> =
                s.unicode_word_indices().map(|(b, _)| place(b)).filter_map(|p| p.try_into().ok()).collect();
            run.set_character_lengths(sizes);
            run.set_word_starts(words);
            let (from, to) = crate::field::selection(t, node);
            let position = |byte| TextPosition { node: me, character_index: place(byte) };
            n.set_text_selection(TextSelection { anchor: position(from), focus: position(to) });
            n.add_action(Action::SetTextSelection);
            n.set_children(vec![me]);
            self.nodes.push((me, run));
        }
        n
    }
}
