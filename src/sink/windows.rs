use std::time::{Duration, Instant};

use akuku_camera::frame::{MAX_HEIGHT, MAX_WIDTH};
use akuku_camera::{Channel, Mapping, Registration, WriterMapping};

use super::{IDLE_YUYV, fill_yuyv};
use crate::shared::Shared;

/// Hands frames to the Akuku cameras that the installer registers. Video apps load the
/// DirectShow filter, the Frame Server loads the Media Foundation source, and both read
/// the frames from shared memory.
pub struct Sink {
    width: u32,
    height: u32,
    outputs: [Output; 2],
    yuyv: Vec<u8>,
}

struct Output {
    channel: Channel,
    mapping: Option<WriterMapping>,
    next_open: Instant,
    warned: bool,
}

impl Output {
    fn retry(&self) -> Duration {
        match self.channel {
            Channel::DirectShow => Duration::from_secs(3),
            // The source creates this mapping when an app opens the camera.
            Channel::MediaFoundation => Duration::from_secs(1),
        }
    }
}

impl Sink {
    pub fn new(width: u32, height: u32, _device: Option<String>) -> Self {
        let now = Instant::now();
        let mut yuyv = vec![0u8; (width * height * 2) as usize];
        fill_yuyv(&mut yuyv, IDLE_YUYV);
        Sink {
            width,
            height,
            outputs: Channel::ALL.map(|channel| Output {
                channel,
                mapping: None,
                next_open: now,
                warned: false,
            }),
            yuyv,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width, height);
        self.yuyv = vec![0u8; (width * height * 2) as usize];
        fill_yuyv(&mut self.yuyv, IDLE_YUYV);
    }

    fn active(&self) -> bool {
        self.width >= 2
            && self.height >= 1
            && self.width <= MAX_WIDTH
            && self.height <= MAX_HEIGHT
            && self.width.is_multiple_of(2)
            && self.outputs.iter().any(|o| o.mapping.is_some())
    }

    pub fn yuyv_mut(&mut self) -> Option<&mut [u8]> {
        self.active().then_some(self.yuyv.as_mut_slice())
    }

    pub fn fill_idle(&mut self) {
        fill_yuyv(&mut self.yuyv, IDLE_YUYV);
    }

    pub fn poll(&mut self, shared: &Shared, notify: &dyn Fn()) {
        let now = Instant::now();
        for output in self
            .outputs
            .iter_mut()
            .filter(|o| o.mapping.is_none() && now >= o.next_open)
        {
            output.next_open = now + output.retry();
            match (Mapping::writer(output.channel), output.channel) {
                (Ok(mapping), Channel::DirectShow) => {
                    output.mapping = Some(mapping);
                    let installed = Registration::dll().is_some();
                    if !installed {
                        eprintln!(
                            "The Akuku camera is not installed. Install Akuku with AkukuSetup.exe from https://filiposki54.github.io/akuku/"
                        );
                    }
                    shared.set_camera_device(installed.then(|| akuku_camera::NAME.to_string()));
                    notify();
                }
                (Ok(mapping), Channel::MediaFoundation) => output.mapping = Some(mapping),
                (Err(e), Channel::DirectShow) if !output.warned => {
                    eprintln!("Could not share frames with the Akuku camera: {e}");
                    output.warned = true;
                }
                (Err(_), _) => {}
            }
        }
    }

    pub fn write(&mut self, _shared: &Shared, _notify: &dyn Fn()) {
        if !self.active() {
            return;
        }
        for mapping in self.outputs.iter_mut().filter_map(|o| o.mapping.as_mut()) {
            mapping.slot().publish(self.width, self.height, &self.yuyv);
        }
    }
}
