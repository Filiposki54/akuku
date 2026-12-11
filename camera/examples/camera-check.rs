//! Checks the Akuku camera the way Media Foundation apps such as Discord see it.
//! `camera-check list` prints the video devices, `camera-check grab` reads frames from
//! the one named Akuku and prints the mean luma of the last frame.

#[cfg(windows)]
fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let result = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
        .ok()
        .ok();
        windows::Win32::Media::MediaFoundation::MFStartup(
            windows::Win32::Media::MediaFoundation::MF_VERSION,
            0,
        )
        .and_then(|()| match mode.as_str() {
            "grab" => check::grab(std::env::args().nth(2)),
            "create" => check::create(),
            "remove" => check::remove(),
            "peek" => check::peek(),
            _ => check::list().map(|_| ()),
        })
    };
    if let Err(e) = result {
        println!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod check {
    use std::time::{Duration, Instant};

    use windows::Win32::Media::KernelStreaming::KSCATEGORY_VIDEO_CAMERA;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::core::{Error, HSTRING, PWSTR, Result, w};

    pub unsafe fn list() -> Result<Vec<(String, IMFActivate)>> {
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.ok_or(Error::empty())?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            let mut devices = std::ptr::null_mut();
            let mut count = 0;
            MFEnumDeviceSources(&attributes, &mut devices, &mut count)?;
            let mut found = Vec::new();
            for i in 0..count as usize {
                let Some(device) = (*devices.add(i)).clone() else {
                    continue;
                };
                let mut name = PWSTR::null();
                let mut len = 0;
                device.GetAllocatedString(
                    &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                    &mut name,
                    &mut len,
                )?;
                found.push((name.to_string().unwrap_or_default(), device));
            }
            println!(
                "media foundation video devices: {}",
                found
                    .iter()
                    .map(|(n, _)| format!("\"{n}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            Ok(found)
        }
    }

    #[derive(Clone, Copy)]
    struct Request {
        width: u32,
        height: u32,
        fps: u32,
    }

    impl Request {
        const DEFAULT: Request = Request {
            width: 1280,
            height: 720,
            fps: 30,
        };

        fn parse(text: &str) -> Result<Request> {
            let bad = || {
                Error::new(
                    MF_E_INVALIDMEDIATYPE,
                    format!("bad grab format {text}, expected WxH@FPS"),
                )
            };
            let (size, fps) = text.split_once('@').ok_or_else(bad)?;
            let (width, height) = size.split_once('x').ok_or_else(bad)?;
            let request = Request {
                width: width.parse().map_err(|_| bad())?,
                height: height.parse().map_err(|_| bad())?,
                fps: fps.parse().map_err(|_| bad())?,
            };
            if request.width == 0 || request.height == 0 || request.fps == 0 {
                return Err(bad());
            }
            Ok(request)
        }

        fn label(&self) -> String {
            format!("{}x{}@{}", self.width, self.height, self.fps)
        }

        fn matches(&self, media_type: &IMFMediaType) -> bool {
            let (Ok(size), Ok(rate)) =
                (unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) }, unsafe {
                    media_type.GetUINT64(&MF_MT_FRAME_RATE)
                })
            else {
                return false;
            };
            let (width, height) = ((size >> 32) as u32, size as u32);
            let (numerator, denominator) = (rate >> 32, rate as u32);
            width == self.width
                && height == self.height
                && denominator != 0
                && numerator == self.fps as u64 * denominator as u64
        }
    }

    unsafe fn describe(media_type: &IMFMediaType) -> String {
        let size = unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE) };
        let rate = unsafe { media_type.GetUINT64(&MF_MT_FRAME_RATE) };
        match (size, rate) {
            (Ok(size), Ok(rate)) => {
                let (numerator, denominator) = (rate >> 32, rate as u32);
                let fps = if denominator == 1 {
                    numerator.to_string()
                } else {
                    format!("{numerator}/{denominator}")
                };
                format!("{}x{}@{fps}", size >> 32, size as u32)
            }
            _ => "incomplete media type".into(),
        }
    }

    unsafe fn select_native(
        reader: &IMFSourceReader,
        stream: u32,
        wanted: Request,
    ) -> Result<IMFMediaType> {
        let mut listed = Vec::new();
        let mut found = None;
        for index in 0u32.. {
            let media_type = match unsafe { reader.GetNativeMediaType(stream, index) } {
                Ok(media_type) => media_type,
                Err(e) if index == 0 => return Err(step("native media types", e)),
                Err(_) => break,
            };
            listed.push(unsafe { describe(&media_type) });
            if found.is_none() && wanted.matches(&media_type) {
                found = Some(media_type);
            }
        }
        found.ok_or_else(|| {
            Error::new(
                MF_E_INVALIDMEDIATYPE,
                format!(
                    "no native media type {}; available: {}",
                    wanted.label(),
                    listed.join(", ")
                ),
            )
        })
    }

    pub unsafe fn grab(request: Option<String>) -> Result<()> {
        unsafe {
            let wanted = request.as_deref().map(Request::parse).transpose()?;
            let expected = wanted.unwrap_or(Request::DEFAULT);
            let (name, device) = list()?
                .into_iter()
                .find(|(n, _)| n.starts_with("Akuku"))
                .ok_or(Error::new(MF_E_NOT_FOUND, "no Akuku camera"))?;
            let source: IMFMediaSource =
                device.ActivateObject().map_err(|e| step("activate", e))?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, None)
                .map_err(|e| step("source reader", e))?;
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            if let Some(wanted) = wanted {
                let native = select_native(&reader, stream, wanted)?;
                reader
                    .SetCurrentMediaType(stream, None, Some(&native))
                    .map_err(|e| step("select media type", e))?;
            }
            let format = reader
                .GetCurrentMediaType(stream)
                .map_err(|e| step("media type", e))?;
            let actual = describe(&format);
            if !expected.matches(&format) {
                return Err(Error::new(
                    MF_E_INVALIDMEDIATYPE,
                    format!("negotiated {actual}, expected {}", expected.label()),
                ));
            }
            let subtype = format.GetGUID(&MF_MT_SUBTYPE)?;
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (width, height) = ((size >> 32) as usize, size as u32 as usize);
            let nv12 = subtype == MFVideoFormat_NV12;
            let expected_duration = 10_000_000 / expected.fps as i64;
            let startup_deadline = Instant::now() + Duration::from_secs(10);
            let mut started = None;
            let (mut frames, mut last) = (0, None);
            while started.is_none_or(|started: Instant| started.elapsed() < Duration::from_secs(4))
            {
                if started.is_none() && Instant::now() >= startup_deadline {
                    break;
                }
                let (mut flags, mut time, mut sample) = (0, 0, None);
                reader
                    .ReadSample(
                        stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut time),
                        Some(&mut sample),
                    )
                    .map_err(|e| step("read sample", e))?;
                if let Some(sample) = sample {
                    let sample_duration = sample
                        .GetSampleDuration()
                        .map_err(|e| step("sample duration", e))?;
                    if sample_duration != expected_duration {
                        return Err(Error::new(
                            MF_E_INVALIDMEDIATYPE,
                            format!(
                                "{actual} sample duration {sample_duration}, expected {expected_duration}"
                            ),
                        ));
                    }
                    // The first ReadSample starts the camera through the frame server.
                    if started.is_some() {
                        frames += 1;
                    } else {
                        started = Some(Instant::now());
                    }
                    last = Some((sample, sample_duration));
                }
            }
            let elapsed = started
                .ok_or_else(|| Error::new(MF_E_END_OF_STREAM, "no frames"))?
                .elapsed()
                .as_secs_f64();
            let delivered = frames as f64 / elapsed;
            let (sample, sample_duration) =
                last.ok_or(Error::new(MF_E_END_OF_STREAM, "no frames"))?;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = if data.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(data, length as usize)
            };
            let luma: Vec<u8> = if nv12 {
                bytes[..(width * height).min(bytes.len())].to_vec()
            } else {
                bytes.iter().step_by(2).copied().collect()
            };
            buffer.Unlock()?;
            if luma.is_empty() {
                return Err(Error::new(MF_E_END_OF_STREAM, "empty frame"));
            }
            source.Shutdown().ok();
            let mean = luma.iter().map(|&y| y as f64).sum::<f64>() / luma.len() as f64;
            let minimum = expected.fps as f64 * 0.75;
            let maximum = expected.fps as f64 * 1.25;
            if delivered < minimum || delivered > maximum {
                return Err(Error::new(
                    MF_E_INVALIDMEDIATYPE,
                    format!(
                        "{} delivered {delivered:.1} fps, outside {minimum:.1}..{maximum:.1}",
                        expected.label()
                    ),
                ));
            }
            println!(
                "grab \"{name}\": {actual} {} {frames} frames in {elapsed:.1} s ({delivered:.1} fps), sample duration {sample_duration}, mean luma {mean:.1}",
                if nv12 { "NV12" } else { "YUY2" }
            );
            Ok(())
        }
    }

    fn step(name: &str, e: Error) -> Error {
        Error::new(e.code(), format!("{name}: {}", e.message()))
    }

    pub unsafe fn peek() -> Result<()> {
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Memory::{
            FILE_MAP_READ, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile,
        };
        for second in 0..6 {
            std::thread::sleep(Duration::from_secs(1));
            let line = match unsafe {
                OpenFileMappingW(FILE_MAP_READ.0, false, w!("Global\\AkukuFrameServer"))
            } {
                Err(e) => format!("open failed: {e}"),
                Ok(handle) => {
                    let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 16) };
                    let line = if view.Value.is_null() {
                        format!("map failed: {}", Error::from_thread())
                    } else {
                        // Akuku writes the header concurrently, so read it as atomics, as the camera does.
                        let words = unsafe {
                            std::slice::from_raw_parts(view.Value as *const AtomicU32, 4)
                        };
                        let [magic, seq, width, height] =
                            std::array::from_fn(|i| words[i].load(Ordering::Acquire));
                        unsafe { UnmapViewOfFile(view).ok() };
                        format!("magic={magic:#x} seq={seq} size={width}x{height}")
                    };
                    unsafe { CloseHandle(handle).ok() };
                    line
                }
            };
            println!("peek {second}: {line}");
        }
        Ok(())
    }

    unsafe fn camera() -> Result<IMFVirtualCamera> {
        let source = HSTRING::from(akuku_camera::SOURCE_CLSID_TEXT);
        unsafe {
            MFCreateVirtualCamera(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_System,
                MFVirtualCameraAccess_CurrentUser,
                w!("Akuku"),
                &source,
                Some(&[KSCATEGORY_VIDEO_CAMERA]),
            )
        }
    }

    pub unsafe fn create() -> Result<()> {
        unsafe { camera()?.Start(None) }
    }

    pub unsafe fn remove() -> Result<()> {
        unsafe { camera()?.Remove() }
    }
}

#[cfg(not(windows))]
fn main() {}
