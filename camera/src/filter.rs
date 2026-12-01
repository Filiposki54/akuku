use std::ffi::c_void;
use std::mem::{ManuallyDrop, size_of};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, E_UNEXPECTED,
    RECT, S_FALSE, S_OK, SIZE,
};
use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows::Win32::Media::DirectShow::{
    AM_FILTER_MISC_FLAGS_IS_SOURCE, AMPROPERTY_PIN_CATEGORY, E_PROP_ID_UNSUPPORTED, E_PROP_SET_UNSUPPORTED, FILTER_INFO,
    FILTER_STATE, IAMFilterMiscFlags, IAMFilterMiscFlags_Impl, IAMStreamConfig, IAMStreamConfig_Impl, IBaseFilter,
    IBaseFilter_Impl, IBaseFilter_Vtbl, IEnumMediaTypes, IEnumMediaTypes_Impl, IEnumPins, IEnumPins_Impl, IFilterGraph, IMediaFilter_Impl,
    IMemAllocator, IMemInputPin, IPin, IPin_Impl, PIN_DIRECTION, PIN_INFO, PINDIR_OUTPUT, State_Paused, State_Running,
    State_Stopped, VFW_E_ALREADY_CONNECTED, VFW_E_INVALIDMEDIATYPE, VFW_E_NO_ACCEPTABLE_TYPES, VFW_E_NOT_CONNECTED,
    VFW_E_NOT_FOUND, VFW_E_NOT_STOPPED, VFW_S_CANT_CUE, VIDEO_STREAM_CONFIG_CAPS,
};
use windows::Win32::Media::IReferenceClock;
use windows::Win32::Media::KernelStreaming::{IKsPropertySet, IKsPropertySet_Impl};
use windows::Win32::Media::MediaFoundation::{
    AM_MEDIA_TYPE, AMPROPSETID_Pin, CLSID_MemoryAllocator, FORMAT_VideoInfo, MEDIASUBTYPE_I420, MEDIASUBTYPE_NV12,
    MEDIASUBTYPE_RGB24, MEDIASUBTYPE_RGB32, MEDIASUBTYPE_YUY2, MEDIATYPE_Video, PIN_CATEGORY_CAPTURE, VIDEOINFOHEADER,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoTaskMemFree,
    CoUninitialize, IClassFactory, IClassFactory_Impl, IPersist_Impl,
};
use windows::core::{BOOL, Error, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCWSTR, PWSTR, Ref, Result, Weak, implement};

use crate::frame::{Liveness, MAX_HEIGHT, MAX_WIDTH, Read};
use crate::picture::{Pixels, Placeholder};
use crate::shm::{Mapping, ReaderMapping};

const CLSID: GUID = GUID::from_u128(crate::CLSID);
const PIN_NAME: &str = "Capture";
const UNITS: i64 = 10_000_000;
/// 16:9 sizes first, then the 4:3 sizes that older apps and Chrome's default (640×480)
/// ask for. A 16:9 frame is shown in a 4:3 size with bars, not stretched.
const SIZES: [(u32, u32); 9] =
    [(1280, 720), (1920, 1080), (640, 360), (960, 540), (848, 480), (640, 480), (320, 240), (1280, 960), (3840, 2160)];
const FASTEST: i64 = UNITS / 60;
const SLOWEST: i64 = UNITS / 5;
const KSPROPERTY_SUPPORT_GET: u32 = 1;

fn wide(text: &str) -> impl Iterator<Item = u16> + '_ {
    text.encode_utf16().chain(Some(0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    pixels: Pixels,
    width: u32,
    height: u32,
    interval: i64,
}

impl Format {
    const DEFAULT: Format = Format { pixels: Pixels::Yuy2, width: 1280, height: 720, interval: UNITS / 30 };

    /// Every pixel format at every size, YUY2 first so the first entries stay what they were.
    fn offered() -> impl Iterator<Item = Format> {
        Pixels::ALL.into_iter().flat_map(|pixels| {
            SIZES.into_iter().map(move |(width, height)| Format { pixels, width, height, ..Format::DEFAULT })
        })
    }

    fn sample_size(&self) -> u32 {
        self.pixels.frame_size(self.width, self.height) as u32
    }

    fn subtype(pixels: Pixels) -> GUID {
        match pixels {
            Pixels::Yuy2 => MEDIASUBTYPE_YUY2,
            Pixels::I420 => MEDIASUBTYPE_I420,
            Pixels::Nv12 => MEDIASUBTYPE_NV12,
            Pixels::Rgb24 => MEDIASUBTYPE_RGB24,
            Pixels::Rgb32 => MEDIASUBTYPE_RGB32,
        }
    }

    fn pixels(subtype: GUID) -> Option<Pixels> {
        Pixels::ALL.into_iter().find(|&p| Self::subtype(p) == subtype)
    }

    fn header(&self) -> VIDEOINFOHEADER {
        VIDEOINFOHEADER {
            rcSource: RECT::default(),
            rcTarget: RECT::default(),
            dwBitRate: (self.sample_size() as i64 * 8 * UNITS / self.interval).min(u32::MAX as i64) as u32,
            dwBitErrorRate: 0,
            AvgTimePerFrame: self.interval,
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width as i32,
                biHeight: self.height as i32,
                biPlanes: 1,
                biBitCount: self.pixels.bits(),
                biCompression: self.pixels.compression(),
                biSizeImage: self.sample_size(),
                ..Default::default()
            },
        }
    }

    /// Fills `mt` with this format. The caller owns `mt.pbFormat` and frees it with `CoTaskMemFree`.
    fn write_to(&self, mt: &mut AM_MEDIA_TYPE) -> Result<()> {
        let format = unsafe { CoTaskMemAlloc(size_of::<VIDEOINFOHEADER>()) } as *mut VIDEOINFOHEADER;
        if format.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        unsafe { format.write(self.header()) };
        *mt = AM_MEDIA_TYPE {
            majortype: MEDIATYPE_Video,
            subtype: Self::subtype(self.pixels),
            bFixedSizeSamples: true.into(),
            bTemporalCompression: false.into(),
            lSampleSize: self.sample_size(),
            formattype: FORMAT_VideoInfo,
            pUnk: ManuallyDrop::new(None),
            cbFormat: size_of::<VIDEOINFOHEADER>() as u32,
            pbFormat: format.cast(),
        };
        Ok(())
    }

    fn to_task_memory(self) -> Result<*mut AM_MEDIA_TYPE> {
        let mt = unsafe { CoTaskMemAlloc(size_of::<AM_MEDIA_TYPE>()) } as *mut AM_MEDIA_TYPE;
        if mt.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        let mut value = AM_MEDIA_TYPE::default();
        if let Err(e) = self.write_to(&mut value) {
            unsafe { CoTaskMemFree(Some(mt.cast())) };
            return Err(e);
        }
        unsafe { mt.write(value) };
        Ok(mt)
    }

    fn parse(mt: *const AM_MEDIA_TYPE) -> Option<Format> {
        let mt = unsafe { mt.as_ref()? };
        let pixels = Self::pixels(mt.subtype)?;
        if mt.majortype != MEDIATYPE_Video
            || mt.formattype != FORMAT_VideoInfo
            || (mt.cbFormat as usize) < size_of::<VIDEOINFOHEADER>()
            || mt.pbFormat.is_null()
        {
            return None;
        }
        let vih = unsafe { (mt.pbFormat as *const VIDEOINFOHEADER).read_unaligned() };
        let (width, height) = (vih.bmiHeader.biWidth, vih.bmiHeader.biHeight);
        // A negative height asks for top-down RGB, which this camera does not send.
        if width < 2 || height < 2 || width > MAX_WIDTH as i32 || height > MAX_HEIGHT as i32 {
            return None;
        }
        if !pixels.allows(width as u32, height as u32) {
            return None;
        }
        let interval = match vih.AvgTimePerFrame {
            0 => Format::DEFAULT.interval,
            t => t.clamp(FASTEST, SLOWEST),
        };
        Some(Format { pixels, width: width as u32, height: height as u32, interval })
    }

    /// Whether `mt` names one exact format rather than a partial type with blanks to fill in.
    fn is_complete(mt: *const AM_MEDIA_TYPE) -> bool {
        unsafe { mt.as_ref() }.is_some_and(|mt| {
            mt.majortype != GUID::zeroed()
                && mt.subtype != GUID::zeroed()
                && mt.formattype != GUID::zeroed()
                && !mt.pbFormat.is_null()
        })
    }

    fn fits(&self, mt: *const AM_MEDIA_TYPE) -> bool {
        let Some(mt) = (unsafe { mt.as_ref() }) else { return true };
        let any = |want: GUID, have: GUID| want == GUID::zeroed() || want == have;
        any(mt.majortype, MEDIATYPE_Video)
            && any(mt.subtype, Self::subtype(self.pixels))
            && any(mt.formattype, FORMAT_VideoInfo)
    }

    fn caps(&self) -> VIDEO_STREAM_CONFIG_CAPS {
        let size = SIZE { cx: self.width as i32, cy: self.height as i32 };
        let bits = |interval: i64| (self.sample_size() as i64 * 8 * UNITS / interval).min(i32::MAX as i64) as i32;
        VIDEO_STREAM_CONFIG_CAPS {
            guid: FORMAT_VideoInfo,
            InputSize: size,
            MinCroppingSize: size,
            MaxCroppingSize: size,
            CropGranularityX: 1,
            CropGranularityY: 1,
            MinOutputSize: size,
            MaxOutputSize: size,
            OutputGranularityX: 1,
            OutputGranularityY: 1,
            MinFrameInterval: FASTEST,
            MaxFrameInterval: SLOWEST,
            MinBitsPerSecond: bits(SLOWEST),
            MaxBitsPerSecond: bits(FASTEST),
            ..Default::default()
        }
    }
}

struct MediaType(AM_MEDIA_TYPE);

impl MediaType {
    fn new(format: Format) -> Result<Self> {
        let mut mt = AM_MEDIA_TYPE::default();
        format.write_to(&mut mt)?;
        Ok(MediaType(mt))
    }
}

impl Drop for MediaType {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.pbFormat as *const c_void)) };
    }
}

#[derive(Clone)]
struct Link {
    peer: IPin,
    input: IMemInputPin,
    allocator: IMemAllocator,
    format: Format,
}

impl Link {
    fn negotiate(peer: &IPin, format: Format) -> Result<Link> {
        let input: IMemInputPin = peer.cast()?;
        let allocator = match unsafe { input.GetAllocator() } {
            Ok(a) => a,
            Err(_) => unsafe { CoCreateInstance(&CLSID_MemoryAllocator, None, CLSCTX_INPROC_SERVER)? },
        };
        let mut want = unsafe { input.GetAllocatorRequirements() }.unwrap_or_default();
        want.cBuffers = want.cBuffers.max(2);
        want.cbBuffer = want.cbBuffer.max(format.sample_size() as i32);
        want.cbAlign = want.cbAlign.max(1);
        let got = unsafe { allocator.SetProperties(&want)? };
        if got.cbBuffer < format.sample_size() as i32 {
            return Err(E_UNEXPECTED.into());
        }
        unsafe { input.NotifyAllocator(&allocator, false)? };
        Ok(Link { peer: peer.clone(), input, allocator, format })
    }
}

/// A DirectShow interface used from any thread. Graph objects are free-threaded.
#[derive(Clone)]
struct Agile<T>(T);
unsafe impl<T> Send for Agile<T> {}
unsafe impl<T> Sync for Agile<T> {}

/// What the filter tells its streaming thread. Pausing only closes `running`: a paused
/// renderer holds the thread inside `Receive` until the graph runs or stops, so waiting
/// for the thread in `Pause` would deadlock. The thread is joined in `Stop`, after the
/// graph has stopped everything downstream.
struct Gate {
    stop: AtomicBool,
    running: AtomicBool,
    start: AtomicI64,
    /// Set when the thread stops delivering, before it winds down.
    ended: AtomicBool,
}

/// RAII guard for COM initialization on the streaming thread. Only calls `CoUninitialize`
/// if `CoInitializeEx` succeeded (`S_OK` or `S_FALSE`), and drops after COM handles.
struct ComApartment(bool);

impl ComApartment {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct Stream {
    gate: Arc<Gate>,
    allocator: IMemAllocator,
    thread: JoinHandle<()>,
}

impl Stream {
    fn start(link: &Link, clock: Option<IReferenceClock>, start: i64) -> Result<Stream> {
        unsafe { link.allocator.Commit()? };
        let gate = Arc::new(Gate {
            stop: AtomicBool::new(false),
            running: AtomicBool::new(false),
            start: AtomicI64::new(start),
            ended: AtomicBool::new(false),
        });
        let job = Agile((link.input.clone(), link.allocator.clone(), clock, gate.clone()));
        let format = link.format;
        let thread = thread::Builder::new()
            .name("akuku-camera".into())
            .spawn(move || {
                let _com = ComApartment::enter();
                let job = job;
                let Agile((input, allocator, clock, gate)) = job;
                Stream::run(&input, &allocator, clock.as_ref(), format, &gate);
                gate.ended.store(true, Ordering::Release);
                drop((input, allocator, clock));
            })
            .map_err(|_| {
                unsafe { link.allocator.Decommit().ok() };
                Error::from(E_OUTOFMEMORY)
            })?;
        Ok(Stream { gate, allocator: link.allocator.clone(), thread })
    }

    fn activate(&self) {
        self.gate.running.store(true, Ordering::Release);
    }

    fn pause(&self) {
        self.gate.running.store(false, Ordering::Relaxed);
    }

    /// Runs again from `start`, unless the thread has ended (downstream refused a sample).
    fn resume(&self, start: i64) -> bool {
        self.gate.start.store(start, Ordering::Relaxed);
        self.gate.running.store(true, Ordering::Release);
        !self.gate.ended.load(Ordering::Acquire)
    }

    fn sample_too_small(reported: i32, needed: usize) -> bool {
        usize::try_from(reported).ok().is_none_or(|n| n < needed)
    }

    fn run(input: &IMemInputPin, allocator: &IMemAllocator, clock: Option<&IReferenceClock>, format: Format, gate: &Gate) {
        let mut source = Source::new(format);
        let interval = Duration::from_nanos(format.interval as u64 * 100);
        let mut due = Instant::now();
        let mut count = 0i64;
        while !gate.stop.load(Ordering::Acquire) {
            if !gate.running.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
                due = Instant::now();
                continue;
            }
            let start = gate.start.load(Ordering::Relaxed);
            let mut sample = None;
            if unsafe { allocator.GetBuffer(&mut sample, None, None, 0) }.is_err() {
                return;
            }
            let Some(sample) = sample else { return };
            let size = format.sample_size() as usize;
            let Ok(data) = (unsafe { sample.GetPointer() }) else { return };
            if data.is_null() || Self::sample_too_small(unsafe { sample.GetSize() }, size) {
                return;
            }
            source.fill(unsafe { std::slice::from_raw_parts_mut(data, size) }, format);
            let begin = match clock.map(|c| unsafe { c.GetTime() }) {
                Some(Ok(now)) => now - start,
                _ => count * format.interval,
            };
            let end = begin + format.interval;
            let delivered = unsafe {
                sample.SetActualDataLength(size as i32).is_ok()
                    && sample.SetTime(Some(&begin), Some(&end)).is_ok()
                    && sample.SetSyncPoint(true).is_ok()
                    && input.Receive(&sample).is_ok()
            };
            if !delivered {
                return;
            }
            count += 1;
            due += interval;
            let now = Instant::now();
            if due > now {
                thread::sleep(due - now);
            } else if now - due > interval * 4 {
                due = now;
            }
        }
    }

    fn stop(self) {
        self.gate.stop.store(true, Ordering::Release);
        unsafe { self.allocator.Decommit().ok() };
        self.thread.join().ok();
    }

    /// Stops an unactivated stream without decommitting a shared allocator owned by another stream.
    fn abort(self) {
        self.gate.stop.store(true, Ordering::Release);
        self.thread.join().ok();
    }
}

/// Where a stream's pictures come from: Akuku's frames while it runs, the placeholder
/// while it does not. A torn read repeats the last frame instead of flashing the placeholder.
struct Source {
    mapping: Option<ReaderMapping>,
    retry: Instant,
    live: Liveness,
    showing_live: bool,
    frame: Vec<u8>,
    next: Vec<u8>,
    placeholder: Vec<u8>,
}

impl Source {
    fn new(format: Format) -> Self {
        let now = Instant::now();
        let (width, height) = (format.width as usize, format.height as usize);
        let mut placeholder = vec![0u8; width * height * 2];
        Placeholder::draw(&mut placeholder, width, height);
        Source {
            mapping: None,
            retry: now,
            live: Liveness::new(now),
            showing_live: false,
            frame: vec![0u8; width * height * 2],
            next: vec![0u8; width * height * 2],
            placeholder,
        }
    }

    fn fill(&mut self, out: &mut [u8], format: Format) {
        let now = Instant::now();
        if self.mapping.is_none() && now >= self.retry {
            self.mapping = Mapping::open().ok();
            self.retry = now + Duration::from_secs(1);
        }
        let (width, height) = (format.width as usize, format.height as usize);
        if let Some(mapping) = &self.mapping {
            let read = (0..3).find_map(|_| match mapping.slot().read(&mut self.next, width, height) {
                Read::Frame { seq } => Some(Some(seq)),
                Read::Torn => None,
                Read::Empty => Some(None),
            });
            match read {
                Some(Some(seq)) => {
                    std::mem::swap(&mut self.frame, &mut self.next);
                    self.showing_live = self.live.is_live(seq, now);
                }
                Some(None) => self.showing_live = false,
                None => {}
            }
        }
        let picture = if self.showing_live { &self.frame } else { &self.placeholder };
        format.pixels.convert(picture, width, height, out);
    }
}

struct State {
    mode: FILTER_STATE,
    epoch: u64,
    graph: *mut c_void,
    name: [u16; 128],
    clock: Option<IReferenceClock>,
    preferred: Option<Format>,
    link: Option<Link>,
    stream: Option<Stream>,
}

/// What the filter and its one output pin share.
struct Core {
    state: Mutex<State>,
}

unsafe impl Sync for Core {}
unsafe impl Send for Core {}

impl Core {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn formats(&self) -> Vec<Format> {
        let s = self.state();
        if let Some(link) = &s.link {
            return vec![link.format];
        }
        let mut list: Vec<Format> = s.preferred.into_iter().collect();
        list.extend(Format::offered().filter(|f| Some(*f) != s.preferred));
        list
    }

    fn current(&self) -> Format {
        let s = self.state();
        s.link.as_ref().map(|l| l.format).or(s.preferred).unwrap_or(Format::DEFAULT)
    }

    fn stop_stream(&self) {
        let stream = {
            let mut s = self.state();
            s.epoch = s.epoch.wrapping_add(1);
            s.stream.take()
        };
        if let Some(stream) = stream {
            stream.stop();
        }
    }
}

/// The output pin keeps a strong reference to `Filter` (matching DirectShow `CBasePin`
/// semantics so releasing `IBaseFilter` before `IPin` never causes UAF or refcount
/// resurrection), while `Filter` caches only a weak reference to its live `Pin` so there is
/// no cycle and `IPin` keeps a single COM identity while referenced.
#[implement(IBaseFilter, IAMFilterMiscFlags)]
struct Filter {
    core: Arc<Core>,
    pin: Mutex<Agile<Weak<IPin>>>,
}

impl Filter {
    fn create() -> IBaseFilter {
        let core = Arc::new(Core {
            state: Mutex::new(State {
                mode: State_Stopped,
                epoch: 0,
                graph: std::ptr::null_mut(),
                name: [0; 128],
                clock: None,
                preferred: None,
                link: None,
                stream: None,
            }),
        });
        let filter: IBaseFilter = Filter { core, pin: Mutex::new(Agile(Weak::new())) }.into();
        unsafe { LiveSource::install(&filter) };
        filter
    }
}

impl Filter_Impl {
    fn pin(&self) -> IPin {
        let mut slot = self.pin.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pin) = slot.0.upgrade() {
            return pin;
        }
        let pin: IPin = Pin { core: self.core.clone(), filter: Agile(self.to_interface()) }.into();
        slot.0 = pin.downgrade().unwrap_or_default();
        pin
    }
}

/// Makes `IMediaFilter::GetState` answer `VFW_S_CANT_CUE` while paused, as a live source
/// must. Without it the Filter Graph Manager, asked to run a stopped graph, pauses it and
/// waits for every renderer to get a frame first; a live source sends none while paused,
/// so any graph with a renderer (a preview window, the Sample Grabber and Null Renderer)
/// stays paused forever. The generated `GetState` can only return `S_OK` with a state, so
/// the filter's `IBaseFilter` vtable gets a copy whose `GetState` wraps the generated one.
struct LiveSource;

type GetState = unsafe extern "system" fn(*mut c_void, u32, *mut FILTER_STATE) -> HRESULT;

static GENERATED: OnceLock<GetState> = OnceLock::new();
static PATCHED: OnceLock<IBaseFilter_Vtbl> = OnceLock::new();

impl LiveSource {
    /// # Safety
    /// `filter` is a `Filter` just made by `#[implement]`, not yet shared with another thread.
    /// Its `IBaseFilter` pointer (also its `IMediaFilter` and `IPersist`) points at the slot
    /// that holds its vtable pointer, so the slot is swapped for the patched copy.
    unsafe fn install(filter: &IBaseFilter) {
        let slot = filter.as_raw() as *mut *const IBaseFilter_Vtbl;
        let patched = PATCHED.get_or_init(|| {
            let mut vtable = unsafe { std::ptr::read(*slot) };
            GENERATED.get_or_init(|| vtable.base__.GetState);
            vtable.base__.GetState = Self::get_state;
            vtable
        });
        unsafe { *slot = patched };
    }

    unsafe extern "system" fn get_state(this: *mut c_void, timeout: u32, state: *mut FILTER_STATE) -> HRESULT {
        let Some(generated) = GENERATED.get() else { return E_UNEXPECTED };
        let hr = unsafe { generated(this, timeout, state) };
        if hr == S_OK && unsafe { state.as_ref() } == Some(&State_Paused) { VFW_S_CANT_CUE } else { hr }
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        self.core.stop_stream();
    }
}

impl IPersist_Impl for Filter_Impl {
    fn GetClassID(&self) -> Result<GUID> {
        Ok(CLSID)
    }
}

impl IMediaFilter_Impl for Filter_Impl {
    fn Stop(&self) -> Result<()> {
        self.core.stop_stream();
        self.core.state().mode = State_Stopped;
        Ok(())
    }

    fn Pause(&self) -> Result<()> {
        let mut s = self.core.state();
        if let Some(stream) = &s.stream {
            stream.pause();
        }
        s.epoch = s.epoch.wrapping_add(1);
        s.mode = State_Paused;
        Ok(())
    }

    fn Run(&self, start: i64) -> Result<()> {
        loop {
            let (link, clock, epoch) = {
                let mut s = self.core.state();
                if let Some(stream) = s.stream.take_if(|stream| !stream.resume(start)) {
                    // The thread ended (downstream refused a sample): wait for it, then start anew.
                    drop(s);
                    stream.stop();
                    continue;
                }
                if s.stream.is_some() {
                    s.mode = State_Running;
                    return Ok(());
                }
                let Some(link) = s.link.clone() else {
                    s.mode = State_Running;
                    return Ok(());
                };
                (link, s.clock.clone(), s.epoch)
            };
            let stream = Stream::start(&link, clock, start)?;
            let mut s = self.core.state();
            if s.stream.is_some() {
                // Another `Run` won the race and owns the committed allocator.
                drop(s);
                stream.abort();
                return Ok(());
            }
            if s.epoch != epoch || s.link.is_none() {
                // A concurrent `Stop`, `Pause`, or `Disconnect` superseded this `Run`.
                drop(s);
                stream.stop();
                return Ok(());
            }
            stream.activate();
            s.stream = Some(stream);
            s.mode = State_Running;
            return Ok(());
        }
    }

    fn GetState(&self, _timeout: u32) -> Result<FILTER_STATE> {
        Ok(self.core.state().mode)
    }

    fn SetSyncSource(&self, clock: Ref<IReferenceClock>) -> Result<()> {
        let _prev = std::mem::replace(&mut self.core.state().clock, clock.cloned());
        Ok(())
    }

    fn GetSyncSource(&self) -> Result<IReferenceClock> {
        self.core.state().clock.clone().ok_or_else(Error::empty)
    }
}

impl IBaseFilter_Impl for Filter_Impl {
    fn EnumPins(&self) -> Result<IEnumPins> {
        Ok(Pins { pin: Agile(self.pin()), next: Mutex::new(0) }.into())
    }

    fn FindPin(&self, id: &PCWSTR) -> Result<IPin> {
        if id.is_null() {
            return Err(E_POINTER.into());
        }
        if unsafe { id.as_wide() }.iter().copied().eq(PIN_NAME.encode_utf16()) {
            Ok(self.pin())
        } else {
            Err(VFW_E_NOT_FOUND.into())
        }
    }

    fn QueryFilterInfo(&self, info: *mut FILTER_INFO) -> Result<()> {
        let info = unsafe { info.as_mut() }.ok_or(Error::from(E_POINTER))?;
        let s = self.core.state();
        info.achName = s.name;
        let graph = unsafe { IFilterGraph::from_raw_borrowed(&s.graph) }.cloned();
        unsafe { std::ptr::write(&mut info.pGraph, ManuallyDrop::new(graph)) };
        Ok(())
    }

    fn JoinFilterGraph(&self, graph: Ref<IFilterGraph>, name: &PCWSTR) -> Result<()> {
        let mut s = self.core.state();
        // The graph owns the filter, so the filter keeps only a borrowed pointer to it.
        s.graph = graph.as_ref().map_or(std::ptr::null_mut(), |g| g.as_raw());
        s.name = [0; 128];
        if !name.is_null() {
            for (dst, src) in s.name[..127].iter_mut().zip(unsafe { name.as_wide() }) {
                *dst = *src;
            }
        }
        Ok(())
    }

    fn QueryVendorInfo(&self) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
}

impl IAMFilterMiscFlags_Impl for Filter_Impl {
    fn GetMiscFlags(&self) -> u32 {
        AM_FILTER_MISC_FLAGS_IS_SOURCE.0 as u32
    }
}

#[implement(IPin, IAMStreamConfig, IKsPropertySet)]
struct Pin {
    core: Arc<Core>,
    filter: Agile<IBaseFilter>,
}

impl IPin_Impl for Pin_Impl {
    fn Connect(&self, receiver: Ref<IPin>, mt: *const AM_MEDIA_TYPE) -> Result<()> {
        let peer = receiver.ok()?.clone();
        {
            let s = self.core.state();
            if s.link.is_some() {
                return Err(VFW_E_ALREADY_CONNECTED.into());
            }
            if s.mode != State_Stopped {
                return Err(VFW_E_NOT_STOPPED.into());
            }
        }
        let candidates = match Format::parse(mt) {
            Some(format) => vec![format],
            // A complete type the camera cannot send is refused, not swapped for another size.
            None if Format::is_complete(mt) => return Err(VFW_E_NO_ACCEPTABLE_TYPES.into()),
            None => self.core.formats().into_iter().filter(|f| f.fits(mt)).collect(),
        };
        let me: IPin = self.to_interface();
        for format in candidates {
            let offer = MediaType::new(format)?;
            if unsafe { peer.ReceiveConnection(&me, &offer.0) }.is_err() {
                continue;
            }
            match Link::negotiate(&peer, format) {
                Ok(link) => {
                    let mut s = self.core.state();
                    if s.link.is_some() {
                        drop(s);
                        drop(link);
                        unsafe { peer.Disconnect().ok() };
                        return Err(VFW_E_ALREADY_CONNECTED.into());
                    }
                    if s.mode != State_Stopped {
                        drop(s);
                        drop(link);
                        unsafe { peer.Disconnect().ok() };
                        return Err(VFW_E_NOT_STOPPED.into());
                    }
                    s.link = Some(link);
                    s.epoch = s.epoch.wrapping_add(1);
                    return Ok(());
                }
                Err(_) => {
                    unsafe { peer.Disconnect().ok() };
                }
            }
        }
        Err(VFW_E_NO_ACCEPTABLE_TYPES.into())
    }

    fn ReceiveConnection(&self, _connector: Ref<IPin>, _mt: *const AM_MEDIA_TYPE) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }

    fn Disconnect(&self) -> Result<()> {
        let link = {
            let mut s = self.core.state();
            if s.mode != State_Stopped {
                return Err(VFW_E_NOT_STOPPED.into());
            }
            s.epoch = s.epoch.wrapping_add(1);
            s.link.take()
        };
        if let Some(link) = link {
            unsafe { link.allocator.Decommit().ok() };
        }
        Ok(())
    }

    fn ConnectedTo(&self) -> Result<IPin> {
        self.core.state().link.as_ref().map(|l| l.peer.clone()).ok_or(VFW_E_NOT_CONNECTED.into())
    }

    fn ConnectionMediaType(&self, mt: *mut AM_MEDIA_TYPE) -> Result<()> {
        let mt = unsafe { mt.as_mut() }.ok_or(Error::from(E_POINTER))?;
        let format = self.core.state().link.as_ref().map(|l| l.format);
        match format {
            Some(format) => format.write_to(mt),
            None => {
                *mt = AM_MEDIA_TYPE::default();
                Err(VFW_E_NOT_CONNECTED.into())
            }
        }
    }

    fn QueryPinInfo(&self, info: *mut PIN_INFO) -> Result<()> {
        let info = unsafe { info.as_mut() }.ok_or(Error::from(E_POINTER))?;
        unsafe { std::ptr::write(&mut info.pFilter, ManuallyDrop::new(Some(self.filter.0.clone()))) };
        info.dir = PINDIR_OUTPUT;
        info.achName = [0; 128];
        for (dst, src) in info.achName.iter_mut().zip(wide(PIN_NAME)) {
            *dst = src;
        }
        Ok(())
    }

    fn QueryDirection(&self) -> Result<PIN_DIRECTION> {
        Ok(PINDIR_OUTPUT)
    }

    fn QueryId(&self) -> Result<PWSTR> {
        let text: Vec<u16> = wide(PIN_NAME).collect();
        let out = unsafe { CoTaskMemAlloc(text.len() * 2) } as *mut u16;
        if out.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len()) };
        Ok(PWSTR(out))
    }

    fn QueryAccept(&self, mt: *const AM_MEDIA_TYPE) -> HRESULT {
        if Format::parse(mt).is_some() { S_OK } else { S_FALSE }
    }

    fn EnumMediaTypes(&self) -> Result<IEnumMediaTypes> {
        Ok(MediaTypes { formats: self.core.formats(), next: Mutex::new(0) }.into())
    }

    fn QueryInternalConnections(&self, _pins: windows::core::OutRef<IPin>, _count: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EndOfStream(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }

    fn BeginFlush(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }

    fn EndFlush(&self) -> Result<()> {
        Err(E_UNEXPECTED.into())
    }

    fn NewSegment(&self, _start: i64, _stop: i64, _rate: f64) -> Result<()> {
        Ok(())
    }
}

impl IAMStreamConfig_Impl for Pin_Impl {
    fn SetFormat(&self, mt: *const AM_MEDIA_TYPE) -> Result<()> {
        let mut s = self.core.state();
        if mt.is_null() {
            // A null type resets the pin to its default formats.
            if s.link.is_some() {
                return Err(VFW_E_ALREADY_CONNECTED.into());
            }
            s.preferred = None;
            return Ok(());
        }
        let format = Format::parse(mt).ok_or(Error::from(VFW_E_INVALIDMEDIATYPE))?;
        match &s.link {
            Some(link) if link.format != format => Err(VFW_E_ALREADY_CONNECTED.into()),
            _ => {
                s.preferred = Some(format);
                Ok(())
            }
        }
    }

    fn GetFormat(&self) -> Result<*mut AM_MEDIA_TYPE> {
        self.core.current().to_task_memory()
    }

    fn GetNumberOfCapabilities(&self, count: *mut i32, size: *mut i32) -> Result<()> {
        if count.is_null() || size.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *count = Format::offered().count() as i32;
            *size = size_of::<VIDEO_STREAM_CONFIG_CAPS>() as i32;
        }
        Ok(())
    }

    fn GetStreamCaps(&self, index: i32, mt: *mut *mut AM_MEDIA_TYPE, caps: *mut u8) -> Result<()> {
        if mt.is_null() || caps.is_null() {
            return Err(E_POINTER.into());
        }
        let format = Format::offered().nth(usize::try_from(index).map_err(|_| Error::from(E_INVALIDARG))?);
        let format = format.ok_or(Error::from(S_FALSE))?;
        unsafe {
            *mt = format.to_task_memory()?;
            (caps as *mut VIDEO_STREAM_CONFIG_CAPS).write_unaligned(format.caps());
        }
        Ok(())
    }
}

impl IKsPropertySet_Impl for Pin_Impl {
    fn Set(&self, _set: *const GUID, _id: u32, _: *const c_void, _: u32, _: *const c_void, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Get(
        &self,
        set: *const GUID,
        id: u32,
        _instance: *const c_void,
        _instance_len: u32,
        data: *mut c_void,
        len: u32,
        returned: *mut u32,
    ) -> Result<()> {
        Self::check_category(set, id)?;
        if let Some(returned) = unsafe { returned.as_mut() } {
            *returned = size_of::<GUID>() as u32;
        }
        if data.is_null() {
            return Ok(());
        }
        if (len as usize) < size_of::<GUID>() {
            return Err(E_UNEXPECTED.into());
        }
        unsafe { (data as *mut GUID).write_unaligned(PIN_CATEGORY_CAPTURE) };
        Ok(())
    }

    fn QuerySupported(&self, set: *const GUID, id: u32) -> Result<u32> {
        Self::check_category(set, id)?;
        Ok(KSPROPERTY_SUPPORT_GET)
    }
}

impl Pin_Impl {
    fn check_category(set: *const GUID, id: u32) -> Result<()> {
        if unsafe { set.as_ref() } != Some(&AMPROPSETID_Pin) {
            return Err(E_PROP_SET_UNSUPPORTED.into());
        }
        if id != AMPROPERTY_PIN_CATEGORY.0 as u32 {
            return Err(E_PROP_ID_UNSUPPORTED.into());
        }
        Ok(())
    }
}

#[implement(IEnumPins)]
struct Pins {
    pin: Agile<IPin>,
    next: Mutex<usize>,
}

impl IEnumPins_Impl for Pins_Impl {
    fn Next(&self, count: u32, pins: *mut Option<IPin>, fetched: *mut u32) -> HRESULT {
        if pins.is_null() || (count > 1 && fetched.is_null()) {
            return E_POINTER;
        }
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let n = if *next == 0 && count > 0 { 1 } else { 0 };
        if n == 1 {
            unsafe { pins.write(Some(self.pin.0.clone())) };
            *next = 1;
        }
        if let Some(fetched) = unsafe { fetched.as_mut() } {
            *fetched = n;
        }
        if n == count { S_OK } else { S_FALSE }
    }

    fn Skip(&self, count: u32) -> Result<()> {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        *next = next.saturating_add(count as usize);
        if *next <= 1 { Ok(()) } else { Err(S_FALSE.into()) }
    }

    fn Reset(&self) -> Result<()> {
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumPins> {
        let next = *self.next.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Pins { pin: self.pin.clone(), next: Mutex::new(next) }.into())
    }
}

#[implement(IEnumMediaTypes)]
struct MediaTypes {
    formats: Vec<Format>,
    next: Mutex<usize>,
}

impl IEnumMediaTypes_Impl for MediaTypes_Impl {
    fn Next(&self, count: u32, types: *mut *mut AM_MEDIA_TYPE, fetched: *mut u32) -> HRESULT {
        if types.is_null() || (count > 1 && fetched.is_null()) {
            return E_POINTER;
        }
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        while n < count && *next < self.formats.len() {
            match self.formats[*next].to_task_memory() {
                Ok(mt) => unsafe { types.add(n as usize).write(mt) },
                Err(e) => return e.code(),
            }
            n += 1;
            *next += 1;
        }
        if let Some(fetched) = unsafe { fetched.as_mut() } {
            *fetched = n;
        }
        if n == count { S_OK } else { S_FALSE }
    }

    fn Skip(&self, count: u32) -> Result<()> {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        *next = next.saturating_add(count as usize);
        if *next <= self.formats.len() { Ok(()) } else { Err(S_FALSE.into()) }
    }

    fn Reset(&self) -> Result<()> {
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = 0;
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumMediaTypes> {
        let next = *self.next.lock().unwrap_or_else(|e| e.into_inner());
        Ok(MediaTypes { formats: self.formats.clone(), next: Mutex::new(next) }.into())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        unsafe { Filter::create().query(iid, out).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = std::ptr::null_mut() };
    if unsafe { *clsid } != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory.into();
    unsafe { factory.query(iid, out) }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use windows::core::w;

    use super::*;

    #[test]
    fn sample_size_rejects_negative_and_short_buffers() {
        assert!(Stream::sample_too_small(-1, 0));
        assert!(Stream::sample_too_small(i32::MIN, 1));
        assert!(Stream::sample_too_small(0, 1));
        assert!(Stream::sample_too_small(63, 64));
        assert!(!Stream::sample_too_small(0, 0));
        assert!(!Stream::sample_too_small(64, 64));
        assert!(!Stream::sample_too_small(128, 64));
    }

    #[test]
    fn pin_keeps_filter_alive_for_query_pin_info() {
        let filter = Filter::create();
        let pin = unsafe { filter.FindPin(w!("Capture")) }.expect("capture pin");
        let same = unsafe { filter.FindPin(w!("Capture")) }.expect("same capture pin");
        assert_eq!(pin.as_raw(), same.as_raw());
        drop(same);
        drop(filter);

        let mut info = PIN_INFO::default();
        unsafe { pin.QueryPinInfo(&mut info) }.expect("QueryPinInfo");
        assert_eq!(info.dir, PINDIR_OUTPUT);
        let owner = ManuallyDrop::into_inner(info.pFilter).expect("owning filter");
        let state = unsafe { owner.GetState(0) }.expect("GetState");
        assert_eq!(state, State_Stopped);
    }
}
