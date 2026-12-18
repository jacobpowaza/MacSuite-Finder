//! PulseAudio client (also served by PipeWire through `pipewire-pulse`),
//! loaded at runtime with `dlopen` so that a machine without libpulse simply
//! runs without interface sounds.
//!
//! Only the small part of the asynchronous API that is needed is bound: a
//! private, non-threaded main loop that is driven from the audio worker
//! thread, one context, and one playback stream carrying the properties
//! `media.role = event`, `application.name = Finder` and
//! `application.icon_name = dev.macsuite.Finder`, so that desktop volume
//! mixers show and control it as the application's event sounds.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::time::{Duration, Instant};

use libloading::Library;

use crate::SAMPLE_RATE;
use crate::player::{Backend, OutStream};

const APP_NAME: &CStr = c"Finder";
const APP_ID: &CStr = c"dev.macsuite.Finder";
const ICON_NAME: &CStr = c"dev.macsuite.Finder";
const STREAM_NAME: &CStr = c"Interface sounds";

/// Target server-side buffer (and so the worst-case added latency), in ms.
const TARGET_LATENCY_MS: u32 = 20;
/// How long connecting to the server may take before we give up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

const CONTEXT_READY: c_int = 4;
const CONTEXT_FAILED: c_int = 5;
const CONTEXT_TERMINATED: c_int = 6;
const STREAM_READY: c_int = 2;
const STREAM_FAILED: c_int = 3;
const STREAM_TERMINATED: c_int = 4;
const CONTEXT_NOAUTOSPAWN: c_int = 1;
const SAMPLE_FLOAT32LE: c_int = 5;
const SEEK_RELATIVE: c_int = 0;
const STREAM_ADJUST_LATENCY: c_int = 0x2000;
const STREAM_DONT_INHIBIT_AUTO_SUSPEND: c_int = 0x8000;
const STREAM_FIX_RATE_FORMAT_CHANNELS: c_int = 0x40 | 0x80 | 0x100;

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

enum Mainloop {}
enum MainloopApi {}
enum Context {}
enum Stream {}
enum Proplist {}

/// Function pointers resolved from libpulse. The `Library` is kept alive for
/// as long as any pointer may be called.
struct Api {
    mainloop_new: unsafe extern "C" fn() -> *mut Mainloop,
    mainloop_free: unsafe extern "C" fn(*mut Mainloop),
    mainloop_get_api: unsafe extern "C" fn(*mut Mainloop) -> *mut MainloopApi,
    mainloop_prepare: unsafe extern "C" fn(*mut Mainloop, c_int) -> c_int,
    mainloop_poll: unsafe extern "C" fn(*mut Mainloop) -> c_int,
    mainloop_dispatch: unsafe extern "C" fn(*mut Mainloop) -> c_int,
    proplist_new: unsafe extern "C" fn() -> *mut Proplist,
    proplist_free: unsafe extern "C" fn(*mut Proplist),
    proplist_sets: unsafe extern "C" fn(*mut Proplist, *const c_char, *const c_char) -> c_int,
    context_new: unsafe extern "C" fn(*mut MainloopApi, *const c_char, *const Proplist) -> *mut Context,
    context_connect: unsafe extern "C" fn(*mut Context, *const c_char, c_int, *const c_void) -> c_int,
    context_get_state: unsafe extern "C" fn(*mut Context) -> c_int,
    context_errno: unsafe extern "C" fn(*mut Context) -> c_int,
    context_disconnect: unsafe extern "C" fn(*mut Context),
    context_unref: unsafe extern "C" fn(*mut Context),
    stream_new: unsafe extern "C" fn(
        *mut Context,
        *const c_char,
        *const SampleSpec,
        *const c_void,
        *const Proplist,
    ) -> *mut Stream,
    stream_connect_playback: unsafe extern "C" fn(
        *mut Stream,
        *const c_char,
        *const BufferAttr,
        c_int,
        *const c_void,
        *mut Stream,
    ) -> c_int,
    stream_get_state: unsafe extern "C" fn(*mut Stream) -> c_int,
    stream_writable_size: unsafe extern "C" fn(*mut Stream) -> usize,
    stream_write: unsafe extern "C" fn(*mut Stream, *const c_void, usize, *const c_void, i64, c_int) -> c_int,
    stream_disconnect: unsafe extern "C" fn(*mut Stream) -> c_int,
    stream_unref: unsafe extern "C" fn(*mut Stream),
    strerror: unsafe extern "C" fn(c_int) -> *const c_char,
    _lib: Library,
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {{
        // SAFETY: the symbol type is declared to match the documented libpulse C prototype.
        *unsafe { $lib.get($name) }.map_err(|e| format!("libpulse is missing {}: {e}", String::from_utf8_lossy(&$name[..$name.len() - 1])))?
    }};
}

impl Api {
    fn load() -> Result<Api, String> {
        let lib = ["libpulse.so.0", "libpulse.so"]
            .iter()
            // SAFETY: loading libpulse runs its (well-behaved) initializers.
            .find_map(|name| unsafe { Library::new(name) }.ok())
            .ok_or_else(|| "libpulse is not installed".to_string())?;
        Ok(Api {
            mainloop_new: sym!(lib, b"pa_mainloop_new\0"),
            mainloop_free: sym!(lib, b"pa_mainloop_free\0"),
            mainloop_get_api: sym!(lib, b"pa_mainloop_get_api\0"),
            mainloop_prepare: sym!(lib, b"pa_mainloop_prepare\0"),
            mainloop_poll: sym!(lib, b"pa_mainloop_poll\0"),
            mainloop_dispatch: sym!(lib, b"pa_mainloop_dispatch\0"),
            proplist_new: sym!(lib, b"pa_proplist_new\0"),
            proplist_free: sym!(lib, b"pa_proplist_free\0"),
            proplist_sets: sym!(lib, b"pa_proplist_sets\0"),
            context_new: sym!(lib, b"pa_context_new_with_proplist\0"),
            context_connect: sym!(lib, b"pa_context_connect\0"),
            context_get_state: sym!(lib, b"pa_context_get_state\0"),
            context_errno: sym!(lib, b"pa_context_errno\0"),
            context_disconnect: sym!(lib, b"pa_context_disconnect\0"),
            context_unref: sym!(lib, b"pa_context_unref\0"),
            stream_new: sym!(lib, b"pa_stream_new_with_proplist\0"),
            stream_connect_playback: sym!(lib, b"pa_stream_connect_playback\0"),
            stream_get_state: sym!(lib, b"pa_stream_get_state\0"),
            stream_writable_size: sym!(lib, b"pa_stream_writable_size\0"),
            stream_write: sym!(lib, b"pa_stream_write\0"),
            stream_disconnect: sym!(lib, b"pa_stream_disconnect\0"),
            stream_unref: sym!(lib, b"pa_stream_unref\0"),
            strerror: sym!(lib, b"pa_strerror\0"),
            _lib: lib,
        })
    }

    fn error_text(&self, code: c_int) -> String {
        // SAFETY: pa_strerror returns a static NUL-terminated string (or NULL).
        let p = unsafe { (self.strerror)(code) };
        if p.is_null() {
            format!("error {code}")
        } else {
            // SAFETY: non-null, static, NUL-terminated.
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }
}

/// Owned property list.
struct Props<'a> {
    api: &'a Api,
    ptr: NonNull<Proplist>,
}

impl<'a> Props<'a> {
    fn new(api: &'a Api, entries: &[(&CStr, &CStr)]) -> Result<Self, String> {
        // SAFETY: plain constructor.
        let ptr = NonNull::new(unsafe { (api.proplist_new)() }).ok_or("pa_proplist_new failed")?;
        let props = Props { api, ptr };
        for (k, v) in entries {
            // SAFETY: valid proplist and NUL-terminated strings; libpulse copies them.
            if unsafe { (api.proplist_sets)(props.ptr.as_ptr(), k.as_ptr(), v.as_ptr()) } < 0 {
                return Err(format!("cannot set property {}", k.to_string_lossy()));
            }
        }
        Ok(props)
    }
}

impl Drop for Props<'_> {
    fn drop(&mut self) {
        // SAFETY: we own the proplist.
        unsafe { (self.api.proplist_free)(self.ptr.as_ptr()) }
    }
}

/// The PulseAudio [`Backend`].
pub(crate) struct PulseBackend {
    api: Arc<Api>,
}

impl PulseBackend {
    /// Loads libpulse; the error says why it is unavailable.
    pub(crate) fn load() -> Result<Self, String> {
        Ok(Self { api: Arc::new(Api::load()?) })
    }
}

impl Backend for PulseBackend {
    fn open(&mut self) -> Result<Box<dyn OutStream>, String> {
        Ok(Box::new(PulseStream::connect(Arc::clone(&self.api))?))
    }
}

/// A connected playback stream plus the private main loop that drives it.
struct PulseStream {
    api: Arc<Api>,
    mainloop: *mut Mainloop,
    context: *mut Context,
    stream: *mut Stream,
    /// Frames the server may buffer; also the amount of silence needed to flush.
    buffer_frames: usize,
}

impl PulseStream {
    fn connect(api: Arc<Api>) -> Result<Self, String> {
        // Constructed empty first so that `Drop` cleans up after any failure below.
        let mut this = PulseStream {
            api,
            mainloop: ptr::null_mut(),
            context: ptr::null_mut(),
            stream: ptr::null_mut(),
            buffer_frames: 0,
        };
        let api = Arc::clone(&this.api);
        // SAFETY (whole function): every pointer passed to libpulse comes from
        // libpulse itself, is checked for NULL, and is released in `Drop`.
        unsafe {
            this.mainloop = (api.mainloop_new)();
            if this.mainloop.is_null() {
                return Err("pa_mainloop_new failed".into());
            }
            let mainloop_api = (api.mainloop_get_api)(this.mainloop);

            let ctx_props = Props::new(
                &api,
                &[
                    (c"application.name", APP_NAME),
                    (c"application.id", APP_ID),
                    (c"application.icon_name", ICON_NAME),
                    (c"media.role", c"event"),
                ],
            )?;
            this.context = (api.context_new)(mainloop_api, APP_NAME.as_ptr(), ctx_props.ptr.as_ptr());
            if this.context.is_null() {
                return Err("pa_context_new failed".into());
            }
            if (api.context_connect)(this.context, ptr::null(), CONTEXT_NOAUTOSPAWN, ptr::null()) < 0 {
                return Err(format!("cannot connect: {}", api.error_text((api.context_errno)(this.context))));
            }
            let deadline = Instant::now() + CONNECT_TIMEOUT;
            loop {
                match (api.context_get_state)(this.context) {
                    CONTEXT_READY => break,
                    CONTEXT_FAILED | CONTEXT_TERMINATED => {
                        return Err(format!(
                            "cannot connect to the sound server: {}",
                            api.error_text((api.context_errno)(this.context))
                        ));
                    }
                    _ => {}
                }
                if Instant::now() >= deadline {
                    return Err("timed out connecting to the sound server".into());
                }
                this.iterate(Duration::from_millis(20))?;
            }

            let spec = SampleSpec { format: SAMPLE_FLOAT32LE, rate: SAMPLE_RATE, channels: 1 };
            let stream_props = Props::new(
                &api,
                &[
                    (c"media.role", c"event"),
                    (c"media.name", STREAM_NAME),
                    (c"application.icon_name", ICON_NAME),
                ],
            )?;
            this.stream = (api.stream_new)(
                this.context,
                STREAM_NAME.as_ptr(),
                &spec,
                ptr::null(),
                stream_props.ptr.as_ptr(),
            );
            if this.stream.is_null() {
                return Err(format!("cannot create stream: {}", api.error_text((api.context_errno)(this.context))));
            }
            let frames = (SAMPLE_RATE * TARGET_LATENCY_MS / 1000) as usize;
            this.buffer_frames = frames;
            let bytes = (frames * 4) as u32;
            // Start immediately (no prebuffering) with a small buffer, keeping
            // latency low; unspecified fields use the server's defaults.
            let attr = BufferAttr { maxlength: u32::MAX, tlength: bytes, prebuf: 0, minreq: u32::MAX, fragsize: u32::MAX };
            let flags = STREAM_ADJUST_LATENCY | STREAM_DONT_INHIBIT_AUTO_SUSPEND | STREAM_FIX_RATE_FORMAT_CHANNELS;
            if (api.stream_connect_playback)(this.stream, ptr::null(), &attr, flags, ptr::null(), ptr::null_mut()) < 0 {
                return Err(format!("cannot start playback: {}", api.error_text((api.context_errno)(this.context))));
            }
            let deadline = Instant::now() + CONNECT_TIMEOUT;
            loop {
                match (api.stream_get_state)(this.stream) {
                    STREAM_READY => break,
                    STREAM_FAILED | STREAM_TERMINATED => {
                        return Err(format!(
                            "playback stream failed: {}",
                            api.error_text((api.context_errno)(this.context))
                        ));
                    }
                    _ => {}
                }
                if Instant::now() >= deadline {
                    return Err("timed out creating the playback stream".into());
                }
                this.iterate(Duration::from_millis(20))?;
            }
        }
        Ok(this)
    }

    /// Runs one main-loop iteration, waiting at most `timeout` for events.
    fn iterate(&mut self, timeout: Duration) -> Result<(), String> {
        let api = &self.api;
        let micros = timeout.as_micros().min(i32::MAX as u128) as c_int;
        // SAFETY: `mainloop` is a live main loop owned by `self`.
        unsafe {
            if (api.mainloop_prepare)(self.mainloop, micros) < 0
                || (api.mainloop_poll)(self.mainloop) < 0
                || (api.mainloop_dispatch)(self.mainloop) < 0
            {
                return Err("main loop iteration failed".into());
            }
        }
        Ok(())
    }

    fn check_alive(&self) -> Result<(), String> {
        // SAFETY: live context and stream owned by `self`.
        unsafe {
            if (self.api.context_get_state)(self.context) != CONTEXT_READY
                || (self.api.stream_get_state)(self.stream) != STREAM_READY
            {
                return Err(format!(
                    "connection to the sound server was lost: {}",
                    self.api.error_text((self.api.context_errno)(self.context))
                ));
            }
        }
        Ok(())
    }
}

impl OutStream for PulseStream {
    fn writable_frames(&mut self) -> Result<usize, String> {
        self.check_alive()?;
        // SAFETY: live stream.
        let bytes = unsafe { (self.api.stream_writable_size)(self.stream) };
        if bytes == usize::MAX {
            return Err("cannot query the playback buffer".into());
        }
        Ok(bytes / 4)
    }

    fn write(&mut self, frames: &[f32]) -> Result<(), String> {
        if frames.is_empty() {
            return Ok(());
        }
        // SAFETY: `frames` is valid for `len * 4` bytes; libpulse copies it
        // (no free callback is passed).
        let rc = unsafe {
            (self.api.stream_write)(
                self.stream,
                frames.as_ptr().cast(),
                std::mem::size_of_val(frames),
                ptr::null(),
                0,
                SEEK_RELATIVE,
            )
        };
        if rc < 0 {
            // SAFETY: live context.
            let code = unsafe { (self.api.context_errno)(self.context) };
            return Err(format!("write failed: {}", self.api.error_text(code)));
        }
        Ok(())
    }

    fn wait(&mut self, timeout: Duration) -> Result<(), String> {
        self.iterate(timeout)
    }

    fn flush_frames(&self) -> usize {
        // A little more than the server buffer, so the tail is fully pushed out.
        self.buffer_frames + self.buffer_frames / 2
    }
}

impl Drop for PulseStream {
    fn drop(&mut self) {
        // SAFETY: each pointer is either NULL or owned by us; order is the
        // reverse of creation.
        unsafe {
            if !self.stream.is_null() {
                (self.api.stream_disconnect)(self.stream);
                (self.api.stream_unref)(self.stream);
            }
            if !self.context.is_null() {
                (self.api.context_disconnect)(self.context);
                (self.api.context_unref)(self.context);
            }
            if !self.mainloop.is_null() {
                (self.api.mainloop_free)(self.mainloop);
            }
        }
    }
}
