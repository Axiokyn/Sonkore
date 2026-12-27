//! Once a stream has gone by, decoding it takes no more memory.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn no_allocation_once_it_has_started() {
    for name in ["noise.aac", "main.aac", "ltp.aac", "sbr.aac", "ps.aac", "phases.aac", "wide.aac"] {
        let stream = common::sample(name);
        let mut decoder = stream.decoder().unwrap();
        let mut out = Vec::with_capacity(decoder.info().frame * decoder.info().channels);
        let mut counts = [0; 2];
        for count in &mut counts {
            let before = ALLOCS.load(Ordering::Relaxed);
            for packet in &stream.packets {
                out.clear();
                decoder.decode(packet, &mut out).unwrap();
            }
            *count = ALLOCS.load(Ordering::Relaxed) - before;
        }
        assert_eq!(counts[1], 0, "{name}, and {} the first time", counts[0]);
    }
}
