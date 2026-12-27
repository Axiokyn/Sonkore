//! Once a stream has gone by, decoding it takes no more memory.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Stream, made};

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
    let mut streams: Vec<(String, Vec<u8>)> = made::cores(1);
    streams.extend(made::expresses(1));
    streams.extend(made::masters(1).into_iter().map(|m| (m.name, m.data)));
    for (name, data) in streams {
        let stream = Stream::new(data);
        let packets = stream.packets();
        let mut decoder = stream.decoder().unwrap();
        let info = decoder.info().clone();
        let mut real = Vec::with_capacity(info.frame * info.channels);
        let mut exact = Vec::with_capacity(info.frame * info.channels);
        let mut counts = [0; 3];
        for count in &mut counts {
            let before = ALLOCS.load(Ordering::Relaxed);
            for packet in &packets {
                (real.clear(), exact.clear());
                if info.lossless {
                    decoder.decode_exact(packet, &mut exact).unwrap();
                } else {
                    decoder.decode(packet, &mut real).unwrap();
                }
            }
            *count = ALLOCS.load(Ordering::Relaxed) - before;
        }
        assert_eq!(counts[1..], [0, 0], "{name}, and {} the first time", counts[0]);
    }
}
