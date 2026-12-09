//! Regression test for the cdylib's global allocator under JVM-style thread
//! churn: the thread that loads the library exits, and threads created
//! afterwards call into it.
//!
//! Under a JVM the loader is whichever worker thread needs the parser first,
//! and worker threads come and go. mimalloc v3.3.2 (what crates.io's
//! `mimalloc` 0.1.52 / `libmimalloc-sys` 0.1.49 builds unless its `v2`
//! feature is on) remembers the loader thread —
//! by thread pointer — as "the main thread" and tears its static theap down
//! when that thread exits. glibc then hands the cached stack + TCB to the next
//! new thread, which is mistaken for the main thread, gets the dead theap, and
//! segfaults on its first allocation (`mi_thread_init → mi_heap_main →
//! _mi_subproc`, NULL tld). Upstream fixed this in v3.4.0, and this crate now
//! depends on the official crate from the mimalloc repository at a fixed tag;
//! see the `mimalloc` entry in `Cargo.toml`.
//!
//! A failure here is a crash of the whole test process (SIGSEGV), not an
//! assertion — which is why this lives in its own integration-test binary.
//! Run it whenever the allocator dependency changes (crate, tag or features):
//!
//!     cargo build --release && cargo test --release --test loader_thread_exit

use std::ffi::{c_char, CString};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use libloading::{Library, Symbol};

type ParserNewFromFile =
    unsafe extern "C" fn(path: *const c_char, err: *mut i32) -> *mut u8;

fn dylib_path() -> PathBuf {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let file_name = format!(
        "{}mgroup3_native{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let release = crate_dir.join("target/release").join(&file_name);
    let debug = crate_dir.join("target/debug").join(&file_name);
    if release.exists() {
        release
    } else if debug.exists() {
        debug
    } else {
        panic!(
            "no built dylib found — run `cargo build` or `cargo build --release` first \
             (looked in {:?} and {:?})",
            release, debug
        );
    }
}

/// Makes the cdylib allocate on the calling thread. The path is longer than
/// std's on-stack C-string buffer (384 bytes), so opening it heap-allocates
/// before the (expected) "no such file" error comes back.
fn allocate_in_lib(lib: &Library) {
    let path = CString::new(format!("/{}", "x".repeat(800))).unwrap();
    let new_from_file: Symbol<ParserNewFromFile> =
        unsafe { lib.get(b"mgroup3_parser_new_from_file\0").expect("symbol") };
    let mut err: i32 = 0;
    let parser = unsafe { new_from_file(path.as_ptr(), &mut err) };
    assert!(parser.is_null(), "a nonexistent parserdata path must not load");
    assert_ne!(err, 0);
}

#[test]
fn threads_created_after_the_loader_thread_exited_can_allocate() {
    // The loader thread: dlopen + first allocation, then it exits. The
    // library handle outlives it, as it does in a JVM.
    let lib = thread::spawn(|| {
        let lib = unsafe { Library::new(dylib_path()).expect("load dylib") };
        allocate_in_lib(&lib);
        Arc::new(lib)
    })
    .join()
    .unwrap();

    // One new thread at a time: each gets the previous thread's cached stack,
    // so the very first one already has the loader's thread pointer.
    for _ in 0..64 {
        let lib = Arc::clone(&lib);
        thread::spawn(move || allocate_in_lib(&lib)).join().unwrap();
    }

    // Then pools of short-lived threads, as a worker pool growing and
    // shrinking would produce.
    for _ in 0..50 {
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let lib = Arc::clone(&lib);
                thread::spawn(move || allocate_in_lib(&lib))
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }
}
