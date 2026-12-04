//! Every console graphics object begins with a function table pointer, bookkeeping bits and a reference count
//! (0x10 bytes). Tables begin with IUnknown's three slots, then ID3D12Object's four, then the device child's one.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

pub type HRESULT = i32;
pub const S_OK: HRESULT = 0;
pub const S_FALSE: HRESULT = 1;
pub const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
pub const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
pub const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
pub const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
pub const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

pub type Iid = [u8; 16];

/// An interface id from its text form's fields, in memory order.
pub const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Iid {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

pub const IUNKNOWN: Iid = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

/// The header the title's code reads: the table, the bits (device index in bits 0-2; all zero here), the count.
#[repr(C)]
pub struct Object {
    pub functions: *const *const (),
    pub bits: u32,
    pub refs: AtomicU32,
}

// SAFETY: the table is static and never changes; the count is atomic.
unsafe impl Sync for Object {}
// SAFETY: as above.
unsafe impl Send for Object {}

pub type This = *const Object;

impl Object {
    pub const fn new<const N: usize>(table: &'static Table<N>) -> Self {
        Object { functions: table.0.as_ptr(), bits: 0, refs: AtomicU32::new(0) }
    }
}

/// A function table of `N` slots.
#[repr(transparent)]
pub struct Table<const N: usize>(pub [*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The kinds of object, for the reports of slots not written.
pub const KINDS: [&str; 16] = [
    "device",
    "command queue",
    "command allocator",
    "command list",
    "fence",
    "heap",
    "resource",
    "descriptor heap",
    "pipeline state",
    "root signature",
    "command signature",
    "query heap",
    "swap chain",
    "factory",
    "adapter",
    "output",
];
pub const DEVICE: usize = 0;
pub const QUEUE: usize = 1;
pub const ALLOCATOR: usize = 2;
pub const LIST: usize = 3;
pub const FENCE: usize = 4;
pub const RESOURCE: usize = 6;
pub const HEAP: usize = 5;
pub const DESCRIPTOR_HEAP: usize = 7;
pub const PIPELINE: usize = 8;
pub const ROOT_SIGNATURE: usize = 9;
pub const COMMAND_SIGNATURE: usize = 10;
pub const QUERY_HEAP: usize = 11;

/// The most slots of any table here (tables are longer than the interfaces known, so that a method a newer title
/// adds is reported instead of jumping past the table).
pub const MOST: usize = 192;

static REPORTED: [[AtomicBool; MOST]; KINDS.len()] = [const { [const { AtomicBool::new(false) }; MOST] }; KINDS.len()];

/// Slots called but not written, in the order first called: (kind, slot).
pub static NOT_WRITTEN: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Text form of an interface id.
pub fn guid_text(g: &Iid) -> String {
    let a = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let b = u16::from_le_bytes([g[4], g[5]]);
    let c = u16::from_le_bytes([g[6], g[7]]);
    let d: String = g[8..].iter().map(|x| format!("{x:02x}")).collect();
    format!("{a:08x}-{b:04x}-{c:04x}-{}-{}", &d[..4], &d[4..])
}

/// Notes for the log (the host crate sets the sink).
pub static NOTE: Mutex<Option<fn(&str)>> = Mutex::new(None);

pub fn note(text: &str) {
    if let Some(n) = *NOTE.lock().unwrap_or_else(|e| e.into_inner()) {
        n(text);
    }
}

/// Called once per slot not written (the host crate logs it with the caller's address).
pub static REPORT: Mutex<Option<fn(&'static str, usize)>> = Mutex::new(None);

extern "system" fn missing<const KIND: usize, const SLOT: usize>() -> HRESULT {
    if !REPORTED[KIND][SLOT].swap(true, Ordering::Relaxed) {
        NOT_WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).push((KIND, SLOT));
        if let Some(report) = *REPORT.lock().unwrap_or_else(|e| e.into_inner()) {
            report(KINDS[KIND], SLOT * 8);
        }
    }
    E_NOTIMPL
}

macro_rules! missing_slots {
    ($kind:ident; $($slot:literal)*) => { [$(missing::<$kind, $slot> as *const ()),*] };
}

/// A table whose every slot reports and fails, but IUnknown's AddRef and Release; the caller fills in the rest.
pub const fn missing_table<const KIND: usize, const N: usize>() -> [*const (); N] {
    let all = missing_slots!(KIND;
        0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39
        40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76
        77 78 79 80 81 82 83 84 85 86 87 88 89 90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109
        110 111 112 113 114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135 136 137
        138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157 158 159 160 161 162 163 164 165
        166 167 168 169 170 171 172 173 174 175 176 177 178 179 180 181 182 183 184 185 186 187 188 189 190 191
    );
    assert!(N <= all.len());
    let mut t = [std::ptr::null(); N];
    let mut i = 0;
    while i < N {
        t[i] = all[i];
        i += 1;
    }
    t[1] = add_ref as *const ();
    t[2] = release as *const ();
    t
}

pub extern "system" fn add_ref(this: This) -> u32 {
    // SAFETY: one of our objects.
    unsafe { &*this }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

/// Counts down (never below 0); the object stays (freed by its owner, not here).
pub extern "system" fn release(this: This) -> u32 {
    // SAFETY: one of our objects.
    let refs = &unsafe { &*this }.refs;
    let _ = refs.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
    refs.load(Ordering::Relaxed)
}

/// Hands a new object (`T` begins with its [`Object`]) to the title with one reference. Child objects answer any
/// interface the title asks them for (the console's ids for lists, queues and the rest are not all known; each kind
/// has one table); the device is strict.
pub fn hand_out<T>(object: Box<T>, out: *mut This) -> HRESULT {
    if out.is_null() {
        // Asked only whether creation would succeed.
        return S_FALSE;
    }
    let this: This = Box::into_raw(object).cast();
    add_ref(this);
    // SAFETY: checked non-null.
    unsafe { out.write(this) };
    S_OK
}

/// Release for a boxed `T`: dropped at zero.
pub extern "system" fn release_boxed<T>(this: This) -> u32 {
    // SAFETY: one of our objects.
    let refs = &unsafe { &*this }.refs;
    let before = refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)).unwrap_or(0);
    if before == 1 {
        // SAFETY: made by `hand_out::<T>`; the last reference.
        drop(unsafe { Box::from_raw(this.cast_mut().cast::<T>()) });
    }
    before.saturating_sub(1)
}

/// QueryInterface of a child object: itself, whatever is asked.
pub extern "system" fn query_any(this: This, _iid: *const Iid, out: *mut This) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    add_ref(this);
    // SAFETY: checked non-null.
    unsafe { out.write(this) };
    S_OK
}

/// ID3D12DeviceChild::GetDevice.
pub extern "system" fn parent_device(_: This, iid: *const Iid, out: *mut This) -> HRESULT {
    crate::device::query(iid, out)
}

/// A method that does nothing (descriptor writes and markers in stage 1).
pub extern "system" fn nothing() {}

/// A method that does nothing and succeeds.
pub extern "system" fn ok() -> HRESULT {
    S_OK
}

/// The common slots of a child object's table: QueryInterface (any), AddRef, Release of `T`, the object methods
/// (private data, name: accepted), GetDevice.
pub const fn child_table<T, const KIND: usize, const N: usize>() -> [*const (); N] {
    let mut t = missing_table::<KIND, N>();
    t[0] = query_any as *const ();
    t[2] = release_boxed::<T> as *const ();
    t[3] = ok as *const (); // GetPrivateData
    t[4] = ok as *const (); // SetPrivateData
    t[5] = ok as *const (); // SetPrivateDataInterface
    t[6] = ok as *const (); // SetName
    t[7] = parent_device as *const ();
    t
}

/// Whether `iid` is IUnknown or one of `known`.
pub fn is(iid: *const Iid, known: &[Iid]) -> bool {
    // SAFETY: the title passes an interface id (null tolerated).
    unsafe { iid.as_ref() }.is_some_and(|i| *i == IUNKNOWN || known.contains(i))
}

/// QueryInterface's answer: `this` with a reference more, or null and E_NOINTERFACE.
pub fn answer(this: This, iid: *const Iid, known: &[Iid], out: *mut This) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if is(iid, known) {
        add_ref(this);
        // SAFETY: checked non-null; room for a pointer.
        unsafe { out.write(this) };
        S_OK
    } else {
        // SAFETY: as above.
        unsafe { out.write(std::ptr::null()) };
        E_NOINTERFACE
    }
}

/// The function in slot `byte_offset / 8` of `this`'s table.
///
/// # Safety
/// `this` is one of our objects and `F` the slot's signature.
pub unsafe fn slot<F: Copy>(this: This, byte_offset: usize) -> F {
    // SAFETY: the caller's.
    unsafe {
        let table = (*this).functions;
        let f = *table.add(byte_offset / 8);
        std::mem::transmute_copy(&f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static T: Table<8> = Table(missing_table::<LIST, 8>());

    #[test]
    fn the_header_is_what_the_titles_code_reads() {
        assert_eq!(std::mem::size_of::<Object>(), 0x10);
        assert_eq!(std::mem::offset_of!(Object, refs), 0x0c);
    }

    #[test]
    fn a_slot_not_written_reports_once_and_fails() {
        let o = Object::new(&T);
        let this: This = &o;
        // SAFETY: our object; slot 5 is a missing one (no arguments read).
        let f: extern "system" fn() -> HRESULT = unsafe { slot(this, 5 * 8) };
        assert_eq!(f(), E_NOTIMPL);
        assert_eq!(f(), E_NOTIMPL);
        let n = NOT_WRITTEN.lock().unwrap().iter().filter(|&&s| s == (LIST, 5)).count();
        assert_eq!(n, 1);
        // SAFETY: AddRef and Release.
        let add: extern "system" fn(This) -> u32 = unsafe { slot(this, 8) };
        let rel: extern "system" fn(This) -> u32 = unsafe { slot(this, 16) };
        assert_eq!(add(this), 1);
        assert_eq!(rel(this), 0);
    }
}
