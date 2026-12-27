//! Once a stream has gone by, decoding it takes no more memory.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

use sonkore_wma::asf::Reader;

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

/// Neither to decode nor to read the file.
#[test]
fn no_allocation_once_it_has_started() {
    let entries = std::fs::read_dir(common::folder()).unwrap().map(|entry| entry.unwrap().path());
    for path in entries.filter(|path| path.extension().is_some_and(|e| e == "wma")) {
        let stream = common::Stream::open(&path).unwrap();
        let mut reader = Reader::open(Cursor::new(std::fs::read(&path).unwrap())).unwrap();
        let mut decoder = stream.decoder().unwrap();
        let (mut packet, mut out) = (Vec::new(), Vec::new());
        let mut counts = [0; 2];
        for count in &mut counts {
            let before = ALLOCS.load(Ordering::Relaxed);
            reader.seek(0).unwrap();
            while reader.next(&mut packet).unwrap().is_some() {
                out.clear();
                decoder.decode(&packet, &mut out).unwrap();
            }
            out.clear();
            decoder.finish(&mut out);
            *count = ALLOCS.load(Ordering::Relaxed) - before;
        }
        assert_eq!(counts[1], 0, "{path:?}, and {} the first time", counts[0]);
    }
}
