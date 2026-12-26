// SPDX-License-Identifier: GPL-3.0-or-later
//! Unfolds the components of a window: every element it is made of, in one
//! tree for the window and another for each `for`, `if` and popup.

use crate::design::{Code, Def, Design, Home, Layer, List, Node, Place, Popup, Rep, Scope, Tree};
use crate::ir::{Expr, Id};
use crate::lex::{Result, error};
use crate::parse::{Child, Component, Element};
use crate::types::{Base, Type, name};
use std::collections::HashMap;
use std::rc::Rc;

/// Components inside others: more than this and one has itself inside.
const TOO_DEEP: usize = 200;

impl Design {
    /// The tree of a window.
    pub fn window(&mut self, c: &Rc<Component>, file: usize) -> Result<Id> {
        if self.base_of(&c.root, file, 0)? != Base::Window {
            return error(&c.root.at, format!("{} is exported, but it is not a window", c.name));
        }
        let number = self.number(&c.root);
        let tree = self.trees.len() as Id;
        let inst = self.add_inst(Home::Tree(tree), None, (number, 0), number);
        self.add_tree(Tree { name: c.name.clone(), root: 0, asked_room: None, room_at: None, inst, parent: None });
        let node = self.nodes.len() as Id;
        let scope = self.component_scope(c, file, inst, Place { node, layer: 0 });
        let root = self.element(&c.root, scope, None, tree)?;
        self.trees[tree as usize].root = root;
        Ok(tree)
    }

    fn component_scope(&mut self, c: &Component, file: usize, inst: Id, root: Place) -> Id {
        self.add_scope(Scope {
            file,
            component: name(&c.name),
            inst,
            parent: None,
            ids: HashMap::new(),
            root,
            rep: None,
        })
    }

    /// What an element ends up being.
    fn base_of(&self, e: &Element, file: usize, depth: usize) -> Result<Base> {
        if depth > TOO_DEEP {
            return error(&e.at, format!("{} has itself inside", e.base));
        }
        match self.files[file].names.get(e.base.as_str()) {
            Some(Def::Component(c, file)) => self.base_of(&c.root, *file, depth + 1),
            Some(_) => error(&e.at, format!("{} is not an element", e.base)),
            None => match Base::named(&e.base) {
                Some(b) => Ok(b),
                None => error(&e.at, format!("there is no element {}", e.base)),
            },
        }
    }

    /// An element with its layers and everything inside it.
    fn element(&mut self, e: &Rc<Element>, scope: Id, around: Option<Place>, tree: Id) -> Result<Id> {
        let node = self.nodes.len() as Id;
        self.add_node(Base::Empty, tree, self.scope(scope).inst, self.number(e));
        // Its layers, from the outside in.
        let (mut e, mut scope, mut around) = (e.clone(), scope, around);
        let base = loop {
            let file = self.scope(scope).file;
            let layer = Layer { element: e.clone(), scope, around, names: HashMap::new() };
            self.node_mut(node).layers.push(layer);
            around = None;
            let layer = self.node(node).layers.len() as u32 - 1;
            if !e.id.is_empty() {
                let old = self.scopes[scope as usize].ids.insert(name(&e.id), Place { node, layer });
                if old.is_some() {
                    return error(&e.at, format!("there is another {}", e.id));
                }
            }
            match self.files[file].names.get(e.base.as_str()).cloned() {
                Some(Def::Component(c, file)) => {
                    let outer = self.scope(scope).inst;
                    let number = self.number(&c.root);
                    if self.within(outer, number) {
                        return error(&e.at, format!("{} has itself inside", e.base));
                    }
                    let home = self.inst(outer).home;
                    let inst = self.add_inst(home, Some(outer), (number, 0), self.number(&e));
                    scope = self.component_scope(&c, file, inst, Place { node, layer: layer + 1 });
                    e = c.root.clone();
                }
                Some(_) => return error(&e.at, format!("{} is not an element", e.base)),
                None => match Base::named(&e.base) {
                    Some(b) => break b,
                    None => return error(&e.at, format!("there is no element {}", e.base)),
                },
            }
        };
        let (inst, number) = (self.scope(scope).inst, self.number(&e));
        let n = self.node_mut(node);
        n.base = base;
        n.inst = inst;
        n.number = number;
        let layers = n.layers.len() as u32;
        for layer in 0..layers {
            self.declare(Place { node, layer })?;
        }
        for layer in 0..layers {
            self.bind(Place { node, layer })?;
        }
        self.children(Place { node, layer: layers - 1 }, node, tree)?;
        Ok(node)
    }

    /// Whether an instance is one of a component, or is inside one.
    fn within(&self, mut inst: Id, component: u32) -> bool {
        loop {
            let i = self.inst(inst);
            if i.kind.0 == component {
                return true;
            }
            let Some(p) = i.parent else { return false };
            inst = p;
        }
    }

    /// The children a layer gives, inside `into`; and those of the layers
    /// outside it, unless some `@inside` already placed them.
    fn children(&mut self, p: Place, into: Id, tree: Id) -> Result<()> {
        let e = self.layer(p).element.clone();
        self.list(&e, p, p, into, tree)?;
        if p.layer > 0 && !places_children(&e) {
            self.children(Place { layer: p.layer - 1, ..p }, into, tree)?;
        }
        Ok(())
    }

    /// The children of the element `e`, seen as `me`, that `whole`, a layer of
    /// a component's root, has inside.
    fn list(&mut self, e: &Rc<Element>, me: Place, whole: Place, into: Id, tree: Id) -> Result<()> {
        let scope = self.layer(me).scope;
        for c in &e.children {
            match c {
                Child::Children(at) => {
                    if self.scope(scope).parent.is_some() {
                        return error(at, "@inside cannot be inside a `for`, an `if` or a popup");
                    }
                    if whole.layer > 0 {
                        self.children(Place { layer: whole.layer - 1, ..whole }, into, tree)?;
                    }
                }
                Child::Element(e) => {
                    let base = self.base_of(e, self.scope(scope).file, 0)?;
                    self.child(e, base, scope, me, whole, into, tree)?;
                }
                Child::If(c, e) => {
                    let code = Code { expr: c.clone(), place: me, args: Rc::default() };
                    self.repeated(e, scope, me, code, None, into, tree)?;
                }
                Child::For { item, index, model, element } => {
                    let code = Code { expr: model.clone(), place: me, args: Rc::default() };
                    let names = Some((item.clone(), index.clone()));
                    self.repeated(element, scope, me, code, names, into, tree)?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn child(
        &mut self,
        e: &Rc<Element>,
        base: Base,
        scope: Id,
        me: Place,
        whole: Place,
        into: Id,
        tree: Id,
    ) -> Result<()> {
        if base == Base::Popup {
            return self.popup(e, scope, me, into, tree);
        }
        let components = self.files[self.scope(scope).file].names.contains_key(e.base.as_str());
        if places_children(e) && !components && whole.layer > 0 {
            // It is where the children given to the component go.
            let node = self.plain(e, base, scope, me, tree)?;
            self.attach(node, into);
            return self.list(e, Place { node, layer: 0 }, whole, node, tree);
        }
        if places_children(e) && components {
            return error(&e.at, "@inside cannot be given to another component");
        }
        let node = self.element(e, scope, Some(me), tree)?;
        match base {
            Base::Timer => {
                let inst = self.node(node).inst;
                self.timers.push(node);
                self.insts[inst as usize].timers.push(self.timers.len() as Id - 1);
                self.node_mut(node).which = self.timers.len() as Id - 1;
            }
            Base::PathStart | Base::PathLine | Base::PathArc => {
                if self.node(into).base != Base::Path {
                    return error(&e.at, format!("{} only goes in a Path", e.base));
                }
                self.node_mut(into).pieces.push(node);
            }
            _ => self.attach(node, into),
        }
        Ok(())
    }

    /// An element that is not a component, without its children.
    fn plain(&mut self, e: &Rc<Element>, base: Base, scope: Id, around: Place, tree: Id) -> Result<Id> {
        let node = self.add_node(base, tree, self.scope(scope).inst, self.number(e));
        let layer = Layer { element: e.clone(), scope, around: Some(around), names: HashMap::new() };
        self.node_mut(node).layers.push(layer);
        let me = Place { node, layer: 0 };
        if !e.id.is_empty() && self.scopes[scope as usize].ids.insert(name(&e.id), me).is_some() {
            return error(&e.at, format!("there is another {}", e.id));
        }
        self.declare(me)?;
        self.bind(me)?;
        Ok(node)
    }

    pub fn attach(&mut self, node: Id, into: Id) {
        self.node_mut(node).parent = Some(into);
        self.node_mut(into).children.push(node);
    }

    /// A tree of its own for an element, and the scope of what is in it.
    fn inner_tree(&mut self, e: &Rc<Element>, scope: Id) -> (Id, Id) {
        let s = self.scope(scope);
        let (file, component, root, outer) = (s.file, s.component, s.root, s.inst);
        let tree = self.trees.len() as Id;
        let number = self.number(e);
        let inst = self.add_inst(Home::Tree(tree), Some(outer), (self.inst(outer).kind.0, number), number);
        self.add_tree(Tree {
            name: component.to_string(),
            root: 0,
            asked_room: None,
            room_at: None,
            inst,
            parent: Some(outer),
        });
        let inner =
            self.add_scope(Scope { file, component, inst, parent: Some(scope), ids: HashMap::new(), root, rep: None });
        (tree, inner)
    }

    #[allow(clippy::too_many_arguments)]
    fn repeated(
        &mut self,
        e: &Rc<Element>,
        scope: Id,
        me: Place,
        code: Code,
        names: Option<(String, String)>,
        into: Id,
        tree: Id,
    ) -> Result<()> {
        let outer = self.scope(scope).inst;
        let node = self.add_node(Base::Repeater, tree, outer, self.number(e));
        self.attach(node, into);
        let (inner, inside) = self.inner_tree(e, scope);
        let item = Type::Void;
        let list = names.is_some() && self.layer(me).element.base == "LongList";
        let rep =
            Rep { node, inst: outer, tree: inner, code, names, model: None, item, data: None, index: None, list: None };
        let rep = self.add_rep(rep);
        self.node_mut(node).which = rep;
        self.scopes[inside as usize].rep = Some(rep);
        let root = self.element(e, inside, Some(me), inner)?;
        if self.node(root).base == Base::Popup {
            return error(&e.at, "a popup cannot be repeated");
        }
        if list {
            if self.node(me.node).base != Base::Mover {
                return error(&e.at, "a LongList has to be a Mover");
            }
            let row = ["y", "height"].map(|p| self.own(root, p).expect("every element has them"));
            self.reps[rep as usize].list = Some(List { pane: me.node, row });
        }
        self.trees[inner as usize].root = root;
        Ok(())
    }

    fn popup(&mut self, e: &Rc<Element>, scope: Id, me: Place, into: Id, tree: Id) -> Result<()> {
        let outer = self.scope(scope).inst;
        let (inner, inside) = self.inner_tree(e, scope);
        let root = self.element(e, inside, Some(me), inner)?;
        self.trees[inner as usize].root = root;
        let popup = self.add_popup(Popup {
            node: root,
            inst: outer,
            tree: inner,
            anchor: into,
            open: None,
            position: Expr::Void,
        });
        self.node_mut(root).which = popup;
        // It is also seen from outside, to show it.
        if !e.id.is_empty() {
            let me = Place { node: root, layer: 0 };
            if self.scopes[scope as usize].ids.insert(name(&e.id), me).is_some() {
                return error(&e.at, format!("there is another {}", e.id));
            }
        }
        let _ = tree;
        Ok(())
    }

    /// The nodes of a tree, parents first.
    pub fn nodes_of(&self, tree: Id) -> Vec<Id> {
        let mut all = Vec::new();
        let mut open = vec![self.trees[tree as usize].root];
        while let Some(n) = open.pop() {
            all.push(n);
            open.extend(self.node(n).children.iter().rev());
        }
        all
    }
}

impl Node {
    /// The property of this name, if someone uses it.
    pub fn has(&self, n: &str) -> Option<Id> {
        self.own.get(n).copied()
    }
}

/// Whether some `@inside` is inside, not counting other components'.
fn places_children(e: &Element) -> bool {
    e.children.iter().any(|c| match c {
        Child::Children(_) => true,
        Child::Element(e) => places_children(e),
        // Seen when they are unfolded, where it is a mistake.
        Child::If(..) | Child::For { .. } => false,
    })
}
