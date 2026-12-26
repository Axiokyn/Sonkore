//! Lists the app gives to the interface.

use crate::graph::{self, Node};
use crate::value::{Slot, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Who shows a model and wants to know what changes in it.
pub trait Listener {
    fn row_changed(&self, row: usize);
    fn row_added(&self, row: usize, count: usize);
    fn row_removed(&self, row: usize, count: usize);
    fn reset(&self);
}

/// A listener, to give to the model that says when it changes.
#[derive(Clone)]
pub struct Watcher(pub(crate) Weak<dyn Listener>);

pub trait Watched {
    fn watch(&self, peer: Watcher);
    /// Whoever is being worked out depends on how many rows there are.
    fn depend_on_count(&self);
    fn depend_on_row(&self, row: usize);
}

/// The one of the models that never change.
impl Watched for () {
    fn watch(&self, _: Watcher) {}
    fn depend_on_count(&self) {}
    fn depend_on_row(&self, _: usize) {}
}

/// Tells the interface what changes in a model.
#[derive(Default)]
pub struct Watchers {
    peers: RefCell<Vec<Weak<dyn Listener>>>,
    /// Nodes that stand for the number of rows and for what is in them.
    nodes: Cell<Option<Node>>,
    rows: RefCell<Vec<usize>>,
}

impl Watchers {
    fn each(&self, f: impl Fn(&dyn Listener)) {
        let all: Vec<_> = {
            let mut p = self.peers.borrow_mut();
            p.retain(|p| p.strong_count() > 0);
            p.iter().filter_map(Weak::upgrade).collect()
        };
        all.iter().for_each(|p| f(&**p));
    }

    fn count_changed(&self) {
        self.rows.borrow_mut().clear();
        if let Some(n) = self.nodes.get() {
            graph::mark(n);
            graph::mark(n + 1);
        }
    }

    pub fn row_changed(&self, row: usize) {
        if self.rows.borrow().binary_search(&row).is_ok() {
            graph::mark(self.node() + 1);
        }
        self.each(|p| p.row_changed(row));
    }
    pub fn row_added(&self, row: usize, count: usize) {
        self.count_changed();
        self.each(|p| p.row_added(row, count));
    }
    pub fn row_removed(&self, row: usize, count: usize) {
        self.count_changed();
        self.each(|p| p.row_removed(row, count));
    }
    pub fn reset(&self) {
        self.count_changed();
        self.each(|p| p.reset());
    }

    fn node(&self) -> Node {
        self.nodes.get().unwrap_or_else(|| {
            let n = graph::allocate(2, graph::NONE);
            self.nodes.set(Some(n));
            n
        })
    }
}

impl Drop for Watchers {
    fn drop(&mut self) {
        if let Some(n) = self.nodes.get() {
            drop(graph::release(n, 2));
        }
    }
}

impl Watched for Watchers {
    fn watch(&self, peer: Watcher) {
        self.peers.borrow_mut().push(peer.0);
    }
    fn depend_on_count(&self) {
        if graph::is_tracking() {
            graph::depend(self.node());
        }
    }
    fn depend_on_row(&self, row: usize) {
        if graph::is_tracking() {
            let mut rows = self.rows.borrow_mut();
            if let Err(at) = rows.binary_search(&row) {
                rows.insert(at, row);
            }
            graph::depend(self.node() + 1);
        }
    }
}

pub trait Model {
    type Data;
    fn row_count(&self) -> usize;
    fn row_at(&self, row: usize) -> Option<Self::Data>;
    fn put_row(&self, _row: usize, _data: Self::Data) {}
    fn watched(&self) -> &dyn Watched;
    fn iter(&self) -> EachRow<'_, Self::Data>
    where
        Self: Sized,
    {
        EachRow { model: self, row: 0 }
    }
    fn as_any(&self) -> &dyn Any {
        &()
    }
}

pub struct EachRow<'a, T> {
    model: &'a dyn Model<Data = T>,
    row: usize,
}

impl<T> Iterator for EachRow<'_, T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        if self.row >= self.model.row_count() {
            return None;
        }
        self.row += 1;
        self.model.row_at(self.row - 1)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.model.row_count().saturating_sub(self.row);
        (n, Some(n))
    }
}
impl<T> ExactSizeIterator for EachRow<'_, T> {}

impl<M: Model> Model for Rc<M> {
    type Data = M::Data;
    fn row_count(&self) -> usize {
        (**self).row_count()
    }
    fn row_at(&self, row: usize) -> Option<M::Data> {
        (**self).row_at(row)
    }
    fn put_row(&self, row: usize, data: M::Data) {
        (**self).put_row(row, data)
    }
    fn watched(&self) -> &dyn Watched {
        (**self).watched()
    }
    fn as_any(&self) -> &dyn Any {
        (**self).as_any()
    }
}

/// A model over a vector.
pub struct RowList<T> {
    rows: RefCell<Vec<T>>,
    notify: Watchers,
}

impl<T> Default for RowList<T> {
    fn default() -> Self {
        Vec::new().into()
    }
}
impl<T> From<Vec<T>> for RowList<T> {
    fn from(rows: Vec<T>) -> Self {
        Self { rows: RefCell::new(rows), notify: Watchers::default() }
    }
}
impl<T> FromIterator<T> for RowList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(i: I) -> Self {
        Vec::from_iter(i).into()
    }
}

impl<T: 'static> RowList<T> {
    pub fn push(&self, value: T) {
        self.rows.borrow_mut().push(value);
        self.notify.row_added(self.rows.borrow().len() - 1, 1);
    }
    pub fn insert(&self, row: usize, value: T) {
        self.rows.borrow_mut().insert(row, value);
        self.notify.row_added(row, 1);
    }
    pub fn remove(&self, row: usize) -> T {
        let r = self.rows.borrow_mut().remove(row);
        self.notify.row_removed(row, 1);
        r
    }
    pub fn set_vec(&self, rows: impl Into<Vec<T>>) {
        let old = self.rows.replace(rows.into());
        self.notify.reset();
        drop(old);
    }
    pub fn clear(&self) {
        self.set_vec(Vec::new());
    }
    pub fn extend(&self, more: impl IntoIterator<Item = T>) {
        let (from, count) = {
            let mut rows = self.rows.borrow_mut();
            let from = rows.len();
            rows.extend(more);
            (from, rows.len() - from)
        };
        self.notify.row_added(from, count);
    }
}

impl<T: Clone + 'static> Model for RowList<T> {
    type Data = T;
    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn row_at(&self, row: usize) -> Option<T> {
        self.rows.borrow().get(row).cloned()
    }
    fn put_row(&self, row: usize, data: T) {
        if row < self.row_count() {
            let old = std::mem::replace(&mut self.rows.borrow_mut()[row], data);
            self.notify.row_changed(row);
            drop(old);
        }
    }
    fn watched(&self) -> &dyn Watched {
        &self.notify
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A model that can be shared; empty by default.
pub struct AnyRows<T>(Option<Rc<dyn Model<Data = T>>>);

impl<T> AnyRows<T> {
    pub fn new(model: impl Model<Data = T> + 'static) -> Self {
        Self(Some(Rc::new(model)))
    }
    fn id(&self) -> *const () {
        self.0.as_ref().map_or(std::ptr::null(), |m| Rc::as_ptr(m).cast())
    }
}
impl<T> Clone for AnyRows<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Default for AnyRows<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T> PartialEq for AnyRows<T> {
    fn eq(&self, o: &Self) -> bool {
        self.id() == o.id()
    }
}
impl<T> std::fmt::Debug for AnyRows<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "AnyRows({})", self.row_count())
    }
}
impl<T, M: Model<Data = T> + 'static> From<Rc<M>> for AnyRows<T> {
    fn from(m: Rc<M>) -> Self {
        Self(Some(m))
    }
}
impl<T> From<Rc<dyn Model<Data = T>>> for AnyRows<T> {
    fn from(m: Rc<dyn Model<Data = T>>) -> Self {
        Self(Some(m))
    }
}
impl<T: Clone + 'static> From<&[T]> for AnyRows<T> {
    fn from(rows: &[T]) -> Self {
        Self::new(RowList::from(rows.to_vec()))
    }
}
impl<T: Clone + 'static, const N: usize> From<[T; N]> for AnyRows<T> {
    fn from(rows: [T; N]) -> Self {
        rows.as_slice().into()
    }
}
impl<T> Model for AnyRows<T> {
    type Data = T;
    fn row_count(&self) -> usize {
        self.0.as_ref().map_or(0, |m| m.row_count())
    }
    fn row_at(&self, row: usize) -> Option<T> {
        self.0.as_ref()?.row_at(row)
    }
    fn put_row(&self, row: usize, data: T) {
        if let Some(m) = &self.0 {
            m.put_row(row, data);
        }
    }
    fn watched(&self) -> &dyn Watched {
        self.0.as_ref().map_or(&(), |m| m.watched())
    }
    fn as_any(&self) -> &dyn Any {
        self.0.as_ref().map_or(&(), |m| m.as_any())
    }
}

/// A model of any type, as the interface sees it.
pub trait AnyModel {
    fn count(&self) -> usize;
    fn row(&self, row: usize) -> Option<Value>;
    fn tracker(&self) -> &dyn Watched;
    /// The same for two that are the same model.
    fn id(&self) -> *const ();
    fn as_any(&self) -> &dyn Any;
}

struct Typed<T>(AnyRows<T>);

impl<T: Slot> AnyModel for Typed<T> {
    fn count(&self) -> usize {
        self.0.row_count()
    }
    fn row(&self, row: usize) -> Option<Value> {
        self.0.row_at(row).map(T::into_value)
    }
    fn tracker(&self) -> &dyn Watched {
        self.0.watched()
    }
    fn id(&self) -> *const () {
        self.0.id()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The rows written in the design.
struct Rows(Vec<Value>);

impl AnyModel for Rows {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn row(&self, row: usize) -> Option<Value> {
        self.0.get(row).cloned()
    }
    fn tracker(&self) -> &dyn Watched {
        &()
    }
    fn id(&self) -> *const () {
        (self as *const Self).cast()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn rows(values: Vec<Value>) -> Value {
    Value::Model(Rc::new(Rows(values)))
}

pub fn same(a: &dyn AnyModel, b: &dyn AnyModel) -> bool {
    a.id() == b.id()
}

impl<T: Slot> Slot for AnyRows<T> {
    fn into_value(self) -> Value {
        match self.0 {
            None => Value::Void,
            Some(_) => Value::Model(Rc::new(Typed(self))),
        }
    }
    fn from_value(v: &Value) -> Self {
        let Value::Model(m) = v else { return Self::default() };
        if let Some(t) = m.as_any().downcast_ref::<Typed<T>>() {
            return t.0.clone();
        }
        let rows: Vec<T> = (0..m.count()).filter_map(|i| m.row(i)).map(|v| T::from_value(&v)).collect();
        Self::new(RowList::from(rows))
    }
}
