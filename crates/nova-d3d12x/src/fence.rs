//! Fences: a 64-bit value right after the header (the title also reads it straight from memory: the fence's GPU
//! address is the value's), and the events waiting for it. Stage 1: nothing runs on a GPU, so a queue's Signal
//! sets the value at once.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

use crate::object::{child_table, hand_out, Iid, Object, Table, This, E_INVALIDARG, FENCE, HRESULT, S_OK};

#[repr(C)]
pub struct Fence {
    pub object: Object,
    pub value: AtomicU64,
    flags: u32,
    waiters: Mutex<Vec<(u64, usize)>>,
    changed: Condvar,
}
const _: () = assert!(std::mem::offset_of!(Fence, value) == 0x10);

fn fence<'a>(this: This) -> &'a Fence {
    // SAFETY: called from fence methods and queues with our fences.
    unsafe { &*this.cast::<Fence>() }
}

/// Device method CreateFence(initial, flags, iid, out).
pub extern "system" fn create(_: This, initial: u64, flags: u32, _iid: *const Iid, out: *mut This) -> HRESULT {
    let f = Box::new(Fence {
        object: Object::new(&FUNCTIONS),
        value: AtomicU64::new(initial),
        flags,
        waiters: Mutex::new(Vec::new()),
        changed: Condvar::new(),
    });
    hand_out(f, out)
}

pub extern "system" fn completed(this: This) -> u64 {
    fence(this).value.load(Ordering::Acquire)
}

/// GetCompletedValue as the title calls it: a signal of this fence a queue still holds (queue.rs) is submitted first.
extern "system" fn completed_query(this: This) -> u64 {
    crate::queue::flush_signals_of(this);
    completed(this)
}

extern "system" fn set_event_on_completion(this: This, value: u64, event: *mut c_void) -> HRESULT {
    // Work the queues hold (queue.rs) is submitted up to the signal of this value: the title waits for it.
    if fence(this).value.load(Ordering::Acquire) < value {
        crate::queue::flush_for_fence(this, value);
    }
    let f = fence(this);
    let mut waiters = f.waiters.lock().unwrap_or_else(|e| e.into_inner());
    if f.value.load(Ordering::Acquire) >= value {
        if !event.is_null() {
            crate::device::backend().set_event(event as usize);
        }
        return S_OK;
    }
    if event.is_null() {
        // Blocks until the value gets there (another thread's Signal).
        while f.value.load(Ordering::Acquire) < value {
            waiters = f.changed.wait(waiters).unwrap_or_else(|e| e.into_inner());
        }
        return S_OK;
    }
    waiters.push((value, event as usize));
    S_OK
}

/// Sets the value; events whose value it reached are set, blocked waits woken.
pub fn set(this: This, value: u64) {
    let f = fence(this);
    let mut waiters = f.waiters.lock().unwrap_or_else(|e| e.into_inner());
    f.value.store(value, Ordering::Release);
    waiters.retain(|&(wanted, event)| {
        let reached = wanted <= value;
        if reached {
            crate::device::backend().set_event(event);
        }
        !reached
    });
    drop(waiters);
    f.changed.notify_all();
}

extern "system" fn signal(this: This, value: u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    set(this, value);
    // (A queue may hold a wait for this fence: queue.rs.)
    crate::queue::flush_ready();
    S_OK
}

extern "system" fn creation_flags(this: This) -> u32 {
    fence(this).flags
}

extern "system" fn gpu_address(this: This) -> u64 {
    (&raw const fence(this).value) as u64
}

/// IUnknown 3, object 4, device child 1, fence 3 (+ Fence1's flags), then the console's GPU address.
static FUNCTIONS: Table<24> = {
    let mut f = child_table::<Fence, FENCE, 24>();
    f[8] = completed_query as *const (); // 0x40
    f[9] = set_event_on_completion as *const (); // 0x48
    f[10] = signal as *const (); // 0x50
    f[11] = creation_flags as *const (); // 0x58
    f[12] = gpu_address as *const (); // 0x60
    Table(f)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;

    #[test]
    fn a_signal_wakes_a_blocked_wait_and_the_value_is_in_memory() {
        let mut f: This = std::ptr::null();
        assert_eq!(create(std::ptr::null(), 3, 0, std::ptr::null(), &mut f), S_OK);
        let addr: extern "system" fn(This) -> u64 = unsafe { slot(f, 0x60) };
        assert_eq!(unsafe { (addr(f) as *const u64).read() }, 3);
        let fp = f as usize;
        let t = std::thread::spawn(move || {
            let wait: extern "system" fn(This, u64, *mut c_void) -> HRESULT = unsafe { slot(fp as This, 0x48) };
            wait(fp as This, 7, std::ptr::null_mut())
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let sig: extern "system" fn(This, u64) -> HRESULT = unsafe { slot(f, 0x50) };
        assert_eq!(sig(f, 7), S_OK);
        assert_eq!(t.join().unwrap(), S_OK);
        let done: extern "system" fn(This) -> u64 = unsafe { slot(f, 0x40) };
        assert_eq!(done(f), 7);
        let rel: extern "system" fn(This) -> u32 = unsafe { slot(f, 0x10) };
        assert_eq!(rel(f), 0);
    }
}
