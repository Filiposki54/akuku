use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFActivate_Impl, IMFAsyncCallback, IMFAsyncResult, IMFAttributes,
    IMFAttributes_Impl, IMFGetService, IMFGetService_Impl, IMFMediaEvent,
    IMFMediaEventGenerator_Impl, IMFMediaEventQueue, IMFMediaSource, IMFMediaSource_Impl,
    IMFMediaSourceEx, IMFMediaSourceEx_Impl, IMFMediaStream, IMFMediaStream_Impl, IMFMediaStream2,
    IMFMediaStream2_Impl, IMFMediaType, IMFPresentationDescriptor, IMFStreamDescriptor,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEMediaSample, MENewStream, MESourceStarted,
    MESourceStopped, MEStreamStarted, MEStreamStopped, MEUpdatedStream, MF_ATTRIBUTE_TYPE,
    MF_ATTRIBUTES_MATCH_TYPE, MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
    MF_DEVICESTREAM_FRAMESERVER_SHARED, MF_DEVICESTREAM_STREAM_CATEGORY, MF_DEVICESTREAM_STREAM_ID,
    MF_E_INVALID_STATE_TRANSITION, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE,
    MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_DEFAULT_STRIDE, MF_MT_FIXED_SIZE_SAMPLES,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE, MF_STREAM_STATE,
    MF_STREAM_STATE_RUNNING, MF_STREAM_STATE_STOPPED, MFCreateAttributes, MFCreateEventQueue,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreatePresentationDescriptor, MFCreateSample,
    MFCreateStreamDescriptor, MFFrameSourceTypes_Color, MFGetSystemTime, MFMEDIASOURCE_IS_LIVE,
    MFMediaType_Video, MFSampleExtension_Token, MFVideoFormat_NV12, MFVideoFormat_YUY2,
    MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, Weak, implement,
};

use crate::com::{Agile, ComApartment};
use crate::shm::{Channel, Reader};

const SIZES: [(u32, u32); 3] = [(1280, 720), (1920, 1080), (640, 360)];
const FPS: u32 = 30;
const ERROR_SET_NOT_FOUND: HRESULT = HRESULT(0x8007_0492_u32 as i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pixels {
    Nv12,
    Yuy2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    pixels: Pixels,
    width: u32,
    height: u32,
}

impl Format {
    fn offered() -> impl Iterator<Item = Format> {
        [Pixels::Nv12, Pixels::Yuy2].into_iter().flat_map(|pixels| {
            SIZES.into_iter().map(move |(width, height)| Format {
                pixels,
                width,
                height,
            })
        })
    }

    fn sample_size(&self) -> u32 {
        match self.pixels {
            Pixels::Nv12 => self.width * self.height * 3 / 2,
            Pixels::Yuy2 => self.width * self.height * 2,
        }
    }

    fn media_type(&self) -> Result<IMFMediaType> {
        let (subtype, stride) = match self.pixels {
            Pixels::Nv12 => (MFVideoFormat_NV12, self.width),
            Pixels::Yuy2 => (MFVideoFormat_YUY2, self.width * 2),
        };
        unsafe {
            let mt = MFCreateMediaType()?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            mt.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            mt.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (self.width as u64) << 32 | self.height as u64,
            )?;
            mt.SetUINT64(&MF_MT_FRAME_RATE, (FPS as u64) << 32 | 1)?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mt.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
            mt.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
            mt.SetUINT32(&MF_MT_SAMPLE_SIZE, self.sample_size())?;
            mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, stride)?;
            Ok(mt)
        }
    }

    fn parse(mt: &IMFMediaType) -> Option<Format> {
        let subtype = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
        let size = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        let pixels = match subtype {
            s if s == MFVideoFormat_NV12 => Pixels::Nv12,
            s if s == MFVideoFormat_YUY2 => Pixels::Yuy2,
            _ => return None,
        };
        Format::offered().find(|f| {
            *f == Format {
                pixels,
                width,
                height,
            }
        })
    }
}

/// Answers the stream's sample requests at the frame rate. The frame server asks for the
/// next sample as soon as it has one, so answering at once would spin.
struct Pump {
    requests: Sender<Option<Agile<IUnknown>>>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Pump {
    fn start(queue: IMFMediaEventQueue, format: Format) -> Pump {
        let (requests, waiting) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let job = Agile((queue, stop.clone()));
        let thread = thread::spawn(move || {
            let _com = ComApartment::enter();
            let job = job;
            let Agile((queue, stop)) = job;
            Pump::run(&queue, format, &waiting, &stop);
            drop((queue, waiting));
        });
        Pump {
            requests,
            stop,
            thread,
        }
    }

    fn run(
        queue: &IMFMediaEventQueue,
        format: Format,
        waiting: &Receiver<Option<Agile<IUnknown>>>,
        stop: &AtomicBool,
    ) {
        let (width, height) = (format.width as usize, format.height as usize);
        let interval = Duration::from_secs(1) / FPS;
        let mut reader = Reader::new(Channel::MediaFoundation, width, height);
        let mut due = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let token = match waiting.recv_timeout(Duration::from_secs(1)) {
                Ok(token) => token,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => continue,
            };
            let now = Instant::now();
            if due > now {
                thread::sleep(due - now);
            }
            due = due.max(now) + interval;
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let sample = Pump::sample(reader.next(), format, token.as_ref().map(|t| &t.0));
            let delivered = sample.and_then(|s| unsafe {
                queue.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), HRESULT(0), &s)
            });
            if delivered.is_err() {
                return;
            }
        }
    }

    fn sample(
        yuy2: &[u8],
        format: Format,
        token: Option<&IUnknown>,
    ) -> Result<windows::Win32::Media::MediaFoundation::IMFSample> {
        let size = format.sample_size();
        unsafe {
            let buffer = MFCreateMemoryBuffer(size)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            let out = std::slice::from_raw_parts_mut(data, size as usize);
            match format.pixels {
                Pixels::Yuy2 => out.copy_from_slice(yuy2),
                Pixels::Nv12 => crate::picture::Pixels::Nv12.convert(
                    yuy2,
                    format.width as usize,
                    format.height as usize,
                    out,
                ),
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(size)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(MFGetSystemTime())?;
            sample.SetSampleDuration(10_000_000 / FPS as i64)?;
            if let Some(token) = token {
                sample.SetUnknown(&MFSampleExtension_Token, token)?;
            }
            Ok(sample)
        }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.requests);
        self.thread.join().ok();
    }
}

struct State {
    shut: bool,
    started: bool,
    stream_state: MF_STREAM_STATE,
    pump: Option<Pump>,
}

/// What the source and its one stream share. `source` is a weak reference: the source owns
/// the stream, so a counted reference back would keep both alive forever, and a raw pointer
/// could be revived after its last release while the source is being destroyed.
struct Core {
    state: Mutex<State>,
    transition: Mutex<()>,
    source: Mutex<Option<Agile<Weak<IMFMediaSource>>>>,
    descriptor: IMFPresentationDescriptor,
    stream_descriptor: IMFStreamDescriptor,
    source_events: IMFMediaEventQueue,
    stream_events: IMFMediaEventQueue,
    attributes: IMFAttributes,
}

unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Core {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn live(&self) -> Result<MutexGuard<'_, State>> {
        let s = self.state();
        if s.shut {
            Err(MF_E_SHUTDOWN.into())
        } else {
            Ok(s)
        }
    }

    fn transition(&self) -> MutexGuard<'_, ()> {
        self.transition.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start_pump(&self) -> Result<()> {
        let format = self.selected()?;
        self.stop_pump();
        let mut s = self.live()?;
        s.stream_state = MF_STREAM_STATE_RUNNING;
        s.pump = Some(Pump::start(self.stream_events.clone(), format));
        Ok(())
    }

    fn stop_pump(&self) {
        let pump = self.state().pump.take();
        if let Some(pump) = pump {
            pump.stop();
        }
    }

    fn selected(&self) -> Result<Format> {
        unsafe {
            let handler = self.stream_descriptor.GetMediaTypeHandler()?;
            let current = handler.GetCurrentMediaType()?;
            Format::parse(&current).ok_or(Error::from(MF_E_INVALID_STATE_TRANSITION))
        }
    }
}

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl)]
pub struct Source {
    core: Arc<Core>,
    stream: Agile<IMFMediaStream>,
}

impl Source {
    fn create() -> Result<IMFMediaSource> {
        let types: Vec<Option<IMFMediaType>> = Format::offered()
            .map(|f| f.media_type().map(Some))
            .collect::<Result<_>>()?;
        unsafe {
            let stream_descriptor = MFCreateStreamDescriptor(0, &types)?;
            stream_descriptor
                .GetMediaTypeHandler()?
                .SetCurrentMediaType(types[0].as_ref())?;
            stream_descriptor.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            stream_descriptor.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            stream_descriptor.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            stream_descriptor.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
            let descriptor =
                MFCreatePresentationDescriptor(Some(&[Some(stream_descriptor.clone())]))?;
            descriptor.SelectStream(0)?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let core = Arc::new(Core {
                state: Mutex::new(State {
                    shut: false,
                    started: false,
                    stream_state: MF_STREAM_STATE_STOPPED,
                    pump: None,
                }),
                transition: Mutex::new(()),
                source: Mutex::new(None),
                descriptor,
                stream_descriptor,
                source_events: MFCreateEventQueue()?,
                stream_events: MFCreateEventQueue()?,
                attributes: attributes.ok_or(Error::from(E_POINTER))?,
            });
            let stream: IMFMediaStream =
                IMFMediaStream2::from(Stream { core: core.clone() }).cast()?;
            let source: IMFMediaSource = IMFMediaSourceEx::from(Source {
                core: core.clone(),
                stream: Agile(stream),
            })
            .cast()?;
            *core.source.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Agile(source.downgrade()?));
            Ok(source)
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        *self.core.source.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // Released without Shutdown: shut down anyway, so the stream cannot start a new pump
        // and queued events do not keep the stream and this core alive.
        self.core.state().shut = true;
        self.core.stop_pump();
        unsafe {
            self.core.stream_events.Shutdown().ok();
            self.core.source_events.Shutdown().ok();
        }
    }
}

impl IMFMediaEventGenerator_Impl for Source_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        drop(self.core.live()?);
        unsafe { self.core.source_events.GetEvent(flags.0) }
    }

    fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        drop(self.core.live()?);
        unsafe {
            self.core
                .source_events
                .BeginGetEvent(callback.as_ref(), state.as_ref())
        }
    }

    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        drop(self.core.live()?);
        unsafe { self.core.source_events.EndGetEvent(result.as_ref()) }
    }

    fn QueueEvent(
        &self,
        met: u32,
        ext: *const GUID,
        status: HRESULT,
        value: *const PROPVARIANT,
    ) -> Result<()> {
        drop(self.core.live()?);
        unsafe {
            self.core
                .source_events
                .QueueEventParamVar(met, ext, status, value)
        }
    }
}

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        drop(self.core.live()?);
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        drop(self.core.live()?);
        unsafe { self.core.descriptor.Clone() }
    }

    fn Start(
        &self,
        descriptor: Ref<IMFPresentationDescriptor>,
        _format: *const GUID,
        start: *const PROPVARIANT,
    ) -> Result<()> {
        descriptor.ok()?;
        let _transition = self.core.transition();
        let first = !self.core.live()?.started;
        self.core.start_pump()?;
        self.core.live()?.started = true;
        let none = GUID::zeroed();
        unsafe {
            let event = if first { MENewStream } else { MEUpdatedStream };
            self.core.source_events.QueueEventParamUnk(
                event.0 as u32,
                &none,
                HRESULT(0),
                &self.stream.0,
            )?;
            self.core.stream_events.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &none,
                HRESULT(0),
                start,
            )?;
            self.core.source_events.QueueEventParamVar(
                MESourceStarted.0 as u32,
                &none,
                HRESULT(0),
                start,
            )?;
        }
        Ok(())
    }

    fn Stop(&self) -> Result<()> {
        let _transition = self.core.transition();
        self.core.live()?.stream_state = MF_STREAM_STATE_STOPPED;
        self.core.stop_pump();
        let none = GUID::zeroed();
        unsafe {
            self.core.stream_events.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &none,
                HRESULT(0),
                std::ptr::null(),
            )?;
            self.core.source_events.QueueEventParamVar(
                MESourceStopped.0 as u32,
                &none,
                HRESULT(0),
                std::ptr::null(),
            )?;
        }
        Ok(())
    }

    fn Pause(&self) -> Result<()> {
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        let _transition = self.core.transition();
        {
            let mut s = self.core.live()?;
            s.shut = true;
            s.stream_state = MF_STREAM_STATE_STOPPED;
        }
        *self.core.source.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.core.stop_pump();
        unsafe {
            self.core.stream_events.Shutdown().ok();
            self.core.source_events.Shutdown().ok();
        }
        Ok(())
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        drop(self.core.live()?);
        Ok(self.core.attributes.clone())
    }

    fn GetStreamAttributes(&self, id: u32) -> Result<IMFAttributes> {
        drop(self.core.live()?);
        if id != 0 {
            return Err(windows::Win32::Media::MediaFoundation::MF_E_INVALIDSTREAMNUMBER.into());
        }
        self.core.stream_descriptor.cast()
    }

    fn SetD3DManager(&self, _manager: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(
        &self,
        _service: *const GUID,
        _iid: *const GUID,
        _out: *mut *mut c_void,
    ) -> Result<()> {
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

impl IKsControl_Impl for Source_Impl {
    fn KsProperty(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }

    fn KsMethod(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }

    fn KsEvent(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }
}

#[implement(IMFMediaStream2, IKsControl)]
struct Stream {
    core: Arc<Core>,
}

impl IMFMediaEventGenerator_Impl for Stream_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        drop(self.core.live()?);
        unsafe { self.core.stream_events.GetEvent(flags.0) }
    }

    fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        drop(self.core.live()?);
        unsafe {
            self.core
                .stream_events
                .BeginGetEvent(callback.as_ref(), state.as_ref())
        }
    }

    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        drop(self.core.live()?);
        unsafe { self.core.stream_events.EndGetEvent(result.as_ref()) }
    }

    fn QueueEvent(
        &self,
        met: u32,
        ext: *const GUID,
        status: HRESULT,
        value: *const PROPVARIANT,
    ) -> Result<()> {
        drop(self.core.live()?);
        unsafe {
            self.core
                .stream_events
                .QueueEventParamVar(met, ext, status, value)
        }
    }
}

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        drop(self.core.live()?);
        let source = self
            .core
            .source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|weak| weak.0.upgrade());
        source.ok_or(MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        drop(self.core.live()?);
        Ok(self.core.stream_descriptor.clone())
    }

    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        let s = self.core.live()?;
        let pump = s.pump.as_ref().ok_or(Error::from(
            windows::Win32::Media::MediaFoundation::MF_E_MEDIA_SOURCE_WRONGSTATE,
        ))?;
        pump.requests
            .send(token.cloned().map(Agile))
            .map_err(|_| Error::from(MF_E_SHUTDOWN))
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, value: MF_STREAM_STATE) -> Result<()> {
        let _transition = self.core.transition();
        match value {
            MF_STREAM_STATE_RUNNING => self.core.start_pump(),
            MF_STREAM_STATE_STOPPED => {
                self.core.live()?.stream_state = value;
                self.core.stop_pump();
                Ok(())
            }
            _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(self.core.live()?.stream_state)
    }
}

impl IKsControl_Impl for Stream_Impl {
    fn KsProperty(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }

    fn KsMethod(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }

    fn KsEvent(
        &self,
        _: *const KSIDENTIFIER,
        _: u32,
        _: *mut c_void,
        _: u32,
        _: *mut u32,
    ) -> Result<()> {
        Err(ERROR_SET_NOT_FOUND.into())
    }
}

/// The class the virtual camera registers. The frame server activates the source through it.
#[implement(IMFActivate)]
pub struct Activate {
    attributes: Agile<IMFAttributes>,
    source: Mutex<Option<Agile<IMFMediaSource>>>,
}

impl Activate {
    pub fn create() -> Result<IUnknown> {
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 1)? };
        let activate: IMFActivate = Activate {
            attributes: Agile(attributes.ok_or(Error::from(E_POINTER))?),
            source: Mutex::new(None),
        }
        .into();
        activate.cast()
    }

    fn source(&self) -> MutexGuard<'_, Option<Agile<IMFMediaSource>>> {
        self.source.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl IMFActivate_Impl for Activate_Impl {
    fn ActivateObject(&self, iid: *const GUID, out: *mut *mut c_void) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        let mut slot = self.source();
        if slot.is_none() {
            let source = Source::create()?;
            unsafe {
                let ex: IMFMediaSourceEx = source.cast()?;
                self.attributes.0.CopyAllItems(&ex.GetSourceAttributes()?)?;
            }
            *slot = Some(Agile(source));
        }
        let source = slot
            .as_ref()
            .map(|s| s.0.clone())
            .ok_or(Error::from(E_POINTER))?;
        unsafe { source.query(iid, out).ok() }
    }

    fn ShutdownObject(&self) -> Result<()> {
        if let Some(source) = self.source().take() {
            unsafe { source.0.Shutdown().ok() };
        }
        Ok(())
    }

    fn DetachObject(&self) -> Result<()> {
        self.source().take();
        Ok(())
    }
}

macro_rules! forward {
    ($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty) => {
        fn $name(&self, $($arg: $ty),*) -> $ret {
            unsafe { (Interface::vtable(&self.attributes.0).$name)(self.attributes.0.as_raw(), $(std::mem::transmute_copy(&$arg)),*).ok() }
        }
    };
}

macro_rules! forward_out {
    ($name:ident($($arg:ident: $ty:ty),*) -> $out:ty) => {
        fn $name(&self, $($arg: $ty),*) -> Result<$out> {
            let mut out = std::mem::MaybeUninit::<$out>::zeroed();
            unsafe {
                (Interface::vtable(&self.attributes.0).$name)(self.attributes.0.as_raw(), $(std::mem::transmute_copy(&$arg),)* out.as_mut_ptr().cast()).ok()?;
                Ok(out.assume_init())
            }
        }
    };
}

impl IMFAttributes_Impl for Activate_Impl {
    forward!(GetItem(key: *const GUID, value: *mut PROPVARIANT) -> Result<()>);
    forward_out!(GetItemType(key: *const GUID) -> MF_ATTRIBUTE_TYPE);
    forward_out!(CompareItem(key: *const GUID, value: *const PROPVARIANT) -> BOOL);
    forward_out!(Compare(theirs: Ref<IMFAttributes>, kind: MF_ATTRIBUTES_MATCH_TYPE) -> BOOL);
    forward_out!(GetUINT32(key: *const GUID) -> u32);
    forward_out!(GetUINT64(key: *const GUID) -> u64);
    forward_out!(GetDouble(key: *const GUID) -> f64);
    forward_out!(GetGUID(key: *const GUID) -> GUID);
    forward_out!(GetStringLength(key: *const GUID) -> u32);
    forward!(GetString(key: *const GUID, value: PWSTR, size: u32, length: *mut u32) -> Result<()>);
    forward!(
        GetAllocatedString(key: *const GUID, value: *mut PWSTR, length: *mut u32) -> Result<()>
    );
    forward_out!(GetBlobSize(key: *const GUID) -> u32);
    forward!(GetBlob(key: *const GUID, buf: *mut u8, size: u32, length: *mut u32) -> Result<()>);
    forward!(GetAllocatedBlob(key: *const GUID, buf: *mut *mut u8, size: *mut u32) -> Result<()>);
    forward!(GetUnknown(key: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> Result<()>);
    forward!(SetItem(key: *const GUID, value: *const PROPVARIANT) -> Result<()>);
    forward!(DeleteItem(key: *const GUID) -> Result<()>);
    forward!(DeleteAllItems() -> Result<()>);
    forward!(SetUINT32(key: *const GUID, value: u32) -> Result<()>);
    forward!(SetUINT64(key: *const GUID, value: u64) -> Result<()>);
    forward!(SetDouble(key: *const GUID, value: f64) -> Result<()>);
    forward!(SetGUID(key: *const GUID, value: *const GUID) -> Result<()>);
    fn SetString(&self, key: *const GUID, value: &PCWSTR) -> Result<()> {
        unsafe {
            (Interface::vtable(&self.attributes.0).SetString)(
                self.attributes.0.as_raw(),
                key,
                *value,
            )
            .ok()
        }
    }
    forward!(SetBlob(key: *const GUID, buf: *const u8, size: u32) -> Result<()>);
    forward!(SetUnknown(key: *const GUID, value: Ref<IUnknown>) -> Result<()>);
    forward!(LockStore() -> Result<()>);
    forward!(UnlockStore() -> Result<()>);
    forward_out!(GetCount() -> u32);
    forward!(GetItemByIndex(index: u32, key: *mut GUID, value: *mut PROPVARIANT) -> Result<()>);
    forward!(CopyAllItems(dest: Ref<IMFAttributes>) -> Result<()>);
}
