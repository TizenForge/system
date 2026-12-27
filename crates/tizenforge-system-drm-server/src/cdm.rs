//! `eme::IEME`, the C++ class of the TV for the content decryption modules. The TV has no header for it.
use std::collections::HashMap;
use std::ffi::{CStr, c_int, c_void};
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tizenforge_sys::drmdecrypt::{self, drm_cipher_data, drm_secure_handle, drm_subsample, drm_subsample_list};
use tizenforge_system_drm::{Decrypted, Key, KeyStatus, Packet, code};

// The TV copies this number of bytes of each packet to the TrustZone.
#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<drm_cipher_data>() == 68);

/// The TV before Tizen 4.0 has the `std::string` of GCC 4: one pointer to the text, with a `Shared` before the text.
static OLD_STRINGS: AtomicBool = AtomicBool::new(false);

fn old_strings() -> bool {
    OLD_STRINGS.load(Ordering::Relaxed)
}

/// The layout of `std::string` in libstdc++. A short string points into itself, so it must not move. The string of GCC 4 uses only `data`.
#[repr(C)]
struct CxxString {
    data: *mut u8,
    length: usize,
    buffer: [u8; 16],
}

#[repr(C)]
struct Shared {
    length: usize,
    capacity: usize,
    /// The number of the other strings with this text. It is negative while one string must keep its own copy.
    others: AtomicI32,
}

impl Shared {
    fn allocate(bytes: &[u8]) -> *mut u8 {
        // The library frees each text except its own empty one, so an empty text here also has a capacity.
        let capacity = bytes.len().max(1);
        // SAFETY: the allocation has the size of the header, the text and the zero at the end.
        unsafe {
            let shared: *mut Shared = libc::malloc(size_of::<Shared>() + capacity + 1).cast();
            assert!(!shared.is_null(), "no memory");
            shared.write(Shared { length: bytes.len(), capacity, others: AtomicI32::new(0) });
            let data: *mut u8 = shared.add(1).cast();
            data.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            *data.add(bytes.len()) = 0;
            data
        }
    }

    /// # Safety
    /// `data` must be the text of a live string of GCC 4.
    unsafe fn of(data: *const u8) -> *mut Shared {
        // SAFETY: the header is directly before the text.
        unsafe { data.cast::<Shared>().sub(1).cast_mut() }
    }

    /// # Safety
    /// `data` must be the text of a live string of GCC 4, which nothing uses after this call.
    unsafe fn release(data: *mut u8) {
        // SAFETY: the caller gives a live text. The empty text of the library is static and the only one without a capacity.
        unsafe {
            let shared = Shared::of(data);
            if (*shared).capacity != 0 && (*shared).others.fetch_sub(1, Ordering::AcqRel) <= 0 {
                libc::free(shared.cast());
            }
        }
    }
}

impl CxxString {
    fn new(bytes: &[u8]) -> Box<CxxString> {
        let mut s = Box::new(CxxString { data: null_mut(), length: bytes.len(), buffer: [0; 16] });
        if old_strings() {
            s.data = Shared::allocate(bytes);
        } else if bytes.len() < s.buffer.len() {
            s.buffer[..bytes.len()].copy_from_slice(bytes);
            s.data = s.buffer.as_mut_ptr();
        } else {
            // SAFETY: the allocation has one byte more than the text for the zero at the end.
            unsafe {
                s.data = libc::malloc(bytes.len() + 1).cast();
                assert!(!s.data.is_null(), "no memory");
                s.data.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                *s.data.add(bytes.len()) = 0;
            }
            // A long string has its capacity here.
            s.buffer[..size_of::<usize>()].copy_from_slice(&bytes.len().to_ne_bytes());
        }
        s
    }

    /// # Safety
    /// `this` must point to a live string. A string of GCC 4 has only its first field.
    unsafe fn text<'a>(this: *const CxxString) -> &'a [u8] {
        // SAFETY: a live string has `length` bytes, and this reads `length` only where the string has it.
        unsafe {
            let data = (*this).data;
            let length = if old_strings() { (*Shared::of(data)).length } else { (*this).length };
            std::slice::from_raw_parts(data, length)
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: self is live.
        unsafe { CxxString::text(self) }
    }
}

impl Drop for CxxString {
    fn drop(&mut self) {
        if old_strings() {
            // SAFETY: self owns its text, and this is the last use.
            unsafe { Shared::release(self.data) };
        } else if self.data.cast_const() != self.buffer.as_ptr() {
            // SAFETY: operator new of libstdc++ uses malloc, and so does `new`.
            unsafe { libc::free(self.data.cast()) };
        }
    }
}

/// `std::map<std::string, KeyStatus>` of libstdc++.
#[repr(C)]
struct KeyMap {
    compare: c_int,
    color: c_int,
    root: *mut Node,
    left: *mut c_void,
    right: *mut c_void,
    count: usize,
}

#[repr(C)]
struct Node {
    color: c_int,
    parent: *mut Node,
    left: *mut Node,
    right: *mut Node,
    entry: Entry,
}

#[repr(C)]
union Entry {
    new: ManuallyDrop<Pair<CxxString>>,
    old: Pair<*mut u8>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair<T> {
    id: T,
    status: c_int,
}

impl Entry {
    /// # Safety
    /// The entry must be live, and nothing uses it after this call.
    unsafe fn take(&mut self) -> Key {
        // SAFETY: the version of the library selects the field, and the string of GCC 4 has only the pointer.
        let (id, status) = unsafe {
            if old_strings() {
                let id = CxxString::text((&raw const self.old.id).cast()).to_vec();
                Shared::release(self.old.id);
                (id, self.old.status)
            } else {
                let new = ManuallyDrop::take(&mut self.new);
                (new.id.bytes().to_vec(), new.status)
            }
        };
        Key { id, status: KeyStatus::from_raw(u8::try_from(status).unwrap_or(u8::MAX)) }
    }
}

impl KeyMap {
    fn new() -> Box<KeyMap> {
        let mut map = Box::new(KeyMap { compare: 0, color: 0, root: null_mut(), left: null_mut(), right: null_mut(), count: 0 });
        // An empty map points to its own header.
        map.left = (&raw mut map.color).cast();
        map.right = map.left;
        map
    }

    /// Empties the map and frees its nodes.
    fn take(&mut self) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut nodes = vec![std::mem::replace(&mut self.root, null_mut())];
        while let Some(node) = nodes.pop() {
            if node.is_null() {
                continue;
            }
            // SAFETY: the library made the node with operator new, and nothing else points to it.
            unsafe {
                nodes.extend([(*node).left, (*node).right]);
                keys.push((*node).entry.take());
                libc::free(node.cast());
            }
        }
        keys
    }
}

/// Gets the events of a session on any thread, also during a call.
pub trait Sink: Send + Sync {
    fn message(&self, kind: u8, data: &[u8]);
    fn keys_changed(&self);
}

static SINKS: Mutex<Option<HashMap<usize, Arc<dyn Sink>>>> = Mutex::new(None);

fn sinks() -> MutexGuard<'static, Option<HashMap<usize, Arc<dyn Sink>>>> {
    SINKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `eme::IEventListener`. It stays in memory, because the library can send an event after the end of the session.
#[repr(C)]
struct Listener {
    table: &'static [Method; 6],
    number: usize,
}

#[repr(transparent)]
struct Method(*const c_void);

// SAFETY: the pointers are functions.
unsafe impl Sync for Method {}

static EVENTS: [Method; 6] = [
    Method(on_message as *const c_void),
    Method(on_keys_changed as *const c_void),
    Method(on_removed as *const c_void),
    Method(on_network as *const c_void),
    Method(on_delete as *const c_void),
    Method(on_delete as *const c_void),
];

fn sink(listener: &Listener) -> Option<Arc<dyn Sink>> {
    sinks().as_ref()?.get(&listener.number).cloned()
}

extern "C" fn on_message(this: &Listener, _: *const CxxString, kind: c_int, data: *const CxxString) {
    if let Some(sink) = sink(this) {
        // SAFETY: the library gives a live string.
        sink.message(u8::try_from(kind).unwrap_or(0), unsafe { CxxString::text(data) });
    }
}

extern "C" fn on_keys_changed(this: &Listener, _: *const CxxString) {
    if let Some(sink) = sink(this) {
        sink.keys_changed();
    }
}

extern "C" fn on_removed(_: &Listener, _: *const CxxString) {}

/// Refuses the network of the host. The app sends all messages.
extern "C" fn on_network(_: &Listener) -> c_int {
    6
}

extern "C" fn on_delete(this: *mut c_void) -> *mut c_void {
    this
}

type Object = *mut c_void;

struct Library {
    supported: unsafe extern "C" fn(&CxxString) -> c_int,
    create: unsafe extern "C" fn(*const Listener, &CxxString, bool, c_int) -> Object,
    destroy: unsafe extern "C" fn(Object) -> c_int,
}

fn library() -> Result<&'static Library, i32> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            // SAFETY: the names contain the types of the functions.
            unsafe {
                let handle = libc::dlopen(c"libcdmbase.so.0".as_ptr(), libc::RTLD_NOW);
                if handle.is_null() {
                    log::warn!("system-drm: {:?}", CStr::from_ptr(libc::dlerror()));
                    return None;
                }
                let old = !libc::dlsym(handle, c"_ZN3eme4IEME20isKeySystemSupportedERKSs".as_ptr()).is_null();
                OLD_STRINGS.store(old, Ordering::Relaxed);
                let (supported, create) = if old {
                    (c"_ZN3eme4IEME20isKeySystemSupportedERKSs", c"_ZN3eme4IEME6createEPNS_14IEventListenerERKSsbNS_9CDM_MODELE")
                } else {
                    (
                        c"_ZN3eme4IEME20isKeySystemSupportedERKNSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEEE",
                        c"_ZN3eme4IEME6createEPNS_14IEventListenerERKNSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEEEbNS_9CDM_MODELE",
                    )
                };
                Some(Library {
                    supported: symbol(handle, supported)?,
                    create: symbol(handle, create)?,
                    destroy: symbol(handle, c"_ZN3eme4IEME7destroyEPS0_")?,
                })
            }
        })
        .as_ref()
        .ok_or(code::UNAVAILABLE)
}

/// # Safety
/// `library` must be a live handle, and `T` must be the type of the function.
unsafe fn symbol<T: Copy>(library: *mut c_void, name: &CStr) -> Option<T> {
    const { assert!(size_of::<T>() == size_of::<usize>()) };
    // SAFETY: the caller gives a live handle.
    let found = unsafe { libc::dlsym(library, name.as_ptr()) };
    if found.is_null() {
        log::warn!("system-drm: {name:?} is missing");
        return None;
    }
    // SAFETY: the caller gives the type of the function.
    Some(unsafe { std::mem::transmute_copy(&found) })
}

const SUPPORTED: c_int = 11;

pub fn supported(key_system: &[u8]) -> Result<bool, i32> {
    // SAFETY: the string lives during the call.
    Ok(unsafe { (library()?.supported)(&CxxString::new(key_system)) } == SUPPORTED)
}

/// One object of `eme::IEME` with one session.
pub struct Cdm {
    object: Object,
    number: usize,
    id: Box<CxxString>,
}

/// The positions in the table of `eme::IEME`.
mod method {
    pub const DECRYPTOR: usize = 4;
    pub const SET_CERTIFICATE: usize = 5;
    pub const CREATE: usize = 6;
    pub const GENERATE: usize = 7;
    pub const UPDATE: usize = 9;
    pub const KEYS: usize = 11;
    pub const CLOSE: usize = 12;
}

fn check(code: c_int) -> Result<(), i32> {
    if code == 0 { Ok(()) } else { Err(code) }
}

impl Cdm {
    pub fn open(key_system: &[u8], sink: Arc<dyn Sink>) -> Result<Cdm, i32> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let library = library()?;
        if !supported(key_system)? {
            return Err(code::UNAVAILABLE);
        }
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        sinks().get_or_insert_default().insert(number, sink);
        let listener = Box::leak(Box::new(Listener { table: &EVENTS, number }));
        // SAFETY: the listener lives forever, and 1 is the model of a decryptor in the TrustZone.
        let object = unsafe { (library.create)(listener, &CxxString::new(key_system), false, 1) };
        let mut cdm = Cdm { object, number, id: CxxString::new(b"") };
        if object.is_null() {
            return Err(code::UNAVAILABLE);
        }
        // SAFETY: the method has this type. 0 is a temporary session.
        check(unsafe {
            let create: unsafe extern "C" fn(Object, c_int, &mut CxxString) -> c_int = cdm.method(method::CREATE);
            create(object, 0, &mut cdm.id)
        })?;
        Ok(cdm)
    }

    /// # Safety
    /// `T` must be the type of the method at `index`.
    unsafe fn method<T: Copy>(&self, index: usize) -> T {
        const { assert!(size_of::<T>() == size_of::<usize>()) };
        // SAFETY: the object is live and starts with the pointer to its table.
        unsafe { std::mem::transmute_copy(&*(*self.object.cast::<*const usize>()).add(index)) }
    }

    pub fn set_certificate(&self, certificate: &[u8]) -> Result<(), i32> {
        // SAFETY: the method has this type.
        check(unsafe {
            let set: unsafe extern "C" fn(Object, &CxxString) -> c_int = self.method(method::SET_CERTIFICATE);
            set(self.object, &CxxString::new(certificate))
        })
    }

    pub fn generate(&self, kind: u8, data: &[u8]) -> Result<(), i32> {
        // SAFETY: the method has this type.
        check(unsafe {
            let generate: unsafe extern "C" fn(Object, &CxxString, c_int, &CxxString) -> c_int = self.method(method::GENERATE);
            generate(self.object, &self.id, c_int::from(kind), &CxxString::new(data))
        })
    }

    pub fn update(&self, response: &[u8]) -> Result<(), i32> {
        // SAFETY: the method has this type.
        check(unsafe {
            let update: unsafe extern "C" fn(Object, &CxxString, &CxxString) -> c_int = self.method(method::UPDATE);
            update(self.object, &self.id, &CxxString::new(response))
        })
    }

    pub fn keys(&self) -> Result<Vec<Key>, i32> {
        let mut map = KeyMap::new();
        // SAFETY: the method has this type.
        let code = unsafe {
            let keys: unsafe extern "C" fn(Object, &CxxString, &mut KeyMap) -> c_int = self.method(method::KEYS);
            keys(self.object, &self.id, &mut map)
        };
        let keys = map.take();
        check(code).map(|()| keys)
    }

    /// Gives the connected and the maximum HDCP level as text. Only the Widevine module has this query.
    pub fn hdcp(&self) -> Result<(Vec<u8>, Vec<u8>), i32> {
        type Query = unsafe extern "C" fn(Object, &CxxString, &mut CxxString) -> c_int;
        // SAFETY: the names contain the types. The virtual functions of an object start after two words of its table.
        let query: Query = unsafe {
            let module = libc::dlopen(c"libwvcdm.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
            if module.is_null() {
                return Err(code::UNAVAILABLE);
            }
            let table: *const usize = symbol(module, c"_ZTV9CDMImplWV").ok_or(code::UNAVAILABLE)?;
            if *self.object.cast::<*const usize>() != table.add(2) {
                return Err(code::UNAVAILABLE);
            }
            symbol(module, c"_ZN9CDMImplWV22query_property_androidERKNSt7__cxx1112basic_stringIcSt11char_traitsIcESaIcEEEPS5_")
                .ok_or(code::UNAVAILABLE)?
        };
        let ask = |name: &[u8]| -> Result<Vec<u8>, i32> {
            let mut value = CxxString::new(b"");
            // SAFETY: the object has the class of the function, and the strings live during the call.
            check(unsafe { query(self.object, &CxxString::new(name), &mut value) })?;
            Ok(value.bytes().to_vec())
        };
        Ok((ask(b"HdcpLevel")?, ask(b"MaxHdcpLevel")?))
    }

    pub fn decrypt(&self, packet: &Packet<'_>) -> Result<Decrypted, i32> {
        // SAFETY: the method has this type.
        let decryptor = unsafe {
            let decryptor: unsafe extern "C" fn(Object, &CxxString) -> *mut c_void = self.method(method::DECRYPTOR);
            decryptor(self.object, &self.id)
        };
        if decryptor.is_null() {
            return Err(code::NO_KEY);
        }
        let subsamples: Vec<_> = packet.subsamples.iter().map(|s| drm_subsample { clear: s.clear, encrypted: s.encrypted }).collect();
        let list = drm_subsample_list { count: subsamples.len() as u32, subsamples: subsamples.as_ptr() };
        let cipher = drm_cipher_data {
            algorithm: 1,
            format: 1,
            phase: 0,
            use_out_buffer: false,
            key_id: packet.key_id.as_ptr(),
            key_id_length: packet.key_id.len() as u32,
            data: packet.data.as_ptr(),
            length: packet.data.len() as u32,
            out: null_mut(),
            out_length: 0,
            iv: packet.iv.as_ptr(),
            iv_length: packet.iv.len() as u32,
            subsamples: &list,
            split: null(),
            use_pattern: false,
            crypt_byte_block: 0,
            skip_byte_block: 0,
        };
        let mut own = drm_secure_handle { handle: 0, size: 0, secure: 0 };
        let packets = &raw const cipher;
        let mut out = &raw mut own;
        // SAFETY: all data lives during the call.
        let result = unsafe { drmdecrypt::eme_decryptarray(decryptor, &packets, 1, null(), 0, &mut out) };
        if !out.is_null() && out != &raw mut own {
            // SAFETY: the library made its own allocation for the result.
            unsafe {
                own = *out;
                libc::free(out.cast());
            }
        }
        match result.map(|returned| returned.value) {
            Ok(0) if own.handle != 0 => Ok(Decrypted { handle: own.handle, size: own.size }),
            Ok(2) => Err(code::BUSY),
            Ok(other) => Err(self.reason(&packet.key_id, other)),
            Err(e) => {
                log::warn!("system-drm: {e}");
                Err(code::UNAVAILABLE)
            }
        }
    }

    /// The library gives the same code for a missing key and for other errors.
    fn reason(&self, key_id: &[u8], other: c_int) -> i32 {
        let status = self.keys().ok().and_then(|keys| keys.into_iter().find(|key| key.id == key_id)).map(|key| key.status);
        match status {
            Some(KeyStatus::Usable) => {
                log::warn!("system-drm: the decryptor gives {other}");
                if other == 0 { code::UNAVAILABLE } else { other }
            }
            Some(KeyStatus::OutputNotAllowed) => code::OUTPUT_NOT_ALLOWED,
            _ => code::NO_KEY,
        }
    }
}

impl Drop for Cdm {
    fn drop(&mut self) {
        if !self.object.is_null() {
            // SAFETY: the object is live, and no other code uses it after the drop.
            unsafe {
                let close: unsafe extern "C" fn(Object, &CxxString) -> c_int = self.method(method::CLOSE);
                close(self.object, &self.id);
                if let Ok(library) = library() {
                    (library.destroy)(self.object);
                }
            }
        }
        if let Some(sinks) = sinks().as_mut() {
            sinks.remove(&self.number);
        }
    }
}

/// Frees a packet that no client got.
pub fn release(packet: Decrypted) {
    let mut raw = drm_secure_handle { handle: packet.handle, size: packet.size, secure: 0 };
    // SAFETY: the function only reads the live local value.
    if let Err(e) = unsafe { drmdecrypt::release_handle(&mut raw) } {
        log::warn!("system-drm: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The layout of the strings is global.
    static LAYOUT: Mutex<()> = Mutex::new(());

    fn with_both_layouts(test: impl Fn()) {
        let _guard = LAYOUT.lock().unwrap_or_else(PoisonError::into_inner);
        for old in [true, false] {
            OLD_STRINGS.store(old, Ordering::Relaxed);
            test();
        }
    }

    #[test]
    fn strings_keep_their_bytes() {
        with_both_layouts(|| {
            for length in [0, 1, 15, 16, 5000] {
                let bytes: Vec<u8> = (0..length).map(|i| i as u8).collect();
                assert_eq!(CxxString::new(&bytes).bytes(), bytes);
            }
        });
    }

    #[test]
    fn a_map_gives_all_keys_once() {
        with_both_layouts(|| {
            let node = |id: &[u8], status, left, right| {
                // A short string points into itself, so this test uses only long ones.
                assert!(id.len() >= 16);
                let id = ManuallyDrop::new(CxxString::new(id));
                let entry = if old_strings() {
                    Entry { old: Pair { id: id.data, status } }
                } else {
                    // SAFETY: the original does not drop.
                    Entry { new: ManuallyDrop::new(Pair { id: unsafe { std::ptr::read(&**id) }, status }) }
                };
                // SAFETY: the allocation has the size of a node, and the map owns it.
                unsafe {
                    let node: *mut Node = libc::malloc(size_of::<Node>()).cast();
                    node.write(Node { color: 0, parent: null_mut(), left, right, entry });
                    node
                }
            };
            let mut map = KeyMap::new();
            assert!(map.take().is_empty());
            let left = node(&[1; 16], 0, null_mut(), null_mut());
            let right = node(&[3; 16], 2, null_mut(), null_mut());
            map.root = node(&[2; 16], 1, left, right);
            let mut keys = map.take();
            keys.sort_by(|a, b| a.id.cmp(&b.id));
            let statuses: Vec<_> = keys.iter().map(|key| (key.id[0], key.status)).collect();
            assert_eq!(statuses, [(1, KeyStatus::Usable), (2, KeyStatus::Expired), (3, KeyStatus::OutputNotAllowed)]);
            assert!(map.take().is_empty());
        });
    }

    /// The libstdc++ of each TV has the functions of the old strings, and Tizen 3.0 uses them.
    #[test]
    #[ignore = "needs the TV firmware"]
    fn firmware_library_takes_and_gives_old_strings() {
        type Assign = unsafe extern "C" fn(&mut CxxString, &CxxString) -> *mut CxxString;
        type AssignText = unsafe extern "C" fn(&mut CxxString, *const u8, usize) -> *mut CxxString;
        let _guard = LAYOUT.lock().unwrap_or_else(PoisonError::into_inner);
        OLD_STRINGS.store(true, Ordering::Relaxed);
        // SAFETY: the names contain the types of the functions.
        let (assign, assign_text) = unsafe {
            let library = libc::dlopen(c"libstdc++.so.6".as_ptr(), libc::RTLD_NOW);
            assert!(!library.is_null());
            (symbol::<Assign>(library, c"_ZNSs6assignERKSs").unwrap(), symbol::<AssignText>(library, c"_ZNSs6assignEPKcj").unwrap())
        };
        for text in [&b""[..], b"a", &[7; 5000]] {
            let source = CxxString::new(text);
            let (mut copy, mut own) = (CxxString::new(b"before"), CxxString::new(b""));
            // SAFETY: the strings are live.
            unsafe {
                assign(&mut copy, &source);
                assign_text(&mut own, text.as_ptr(), text.len());
            }
            drop(source);
            assert_eq!((copy.bytes(), own.bytes()), (text, text));
        }
    }

    #[test]
    #[ignore = "needs the TV firmware"]
    fn firmware_library_refuses_an_unknown_key_system() {
        // A firmware image lacks the links to the modules in /opt/usr/apps/ieme, so Widevine needs a test on a TV.
        let _guard = LAYOUT.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(supported(b"com.example.none"), Ok(false));
    }
}
