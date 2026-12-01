use std::time::{Duration, Instant};

use akuku_camera::frame::{MAX_HEIGHT, MAX_WIDTH};
use akuku_camera::{Mapping, Registration, WriterMapping};

use super::yuyv::Yuyv;
use crate::shared::Shared;

/// Hands frames to the Akuku camera filter that the installer registers. Video apps load
/// the filter, and it reads the frames from shared memory.
pub struct Sink {
    width: u32,
    height: u32,
    mapping: Option<WriterMapping>,
    yuyv: Vec<u8>,
    next_open: Instant,
    warned: bool,
}

impl Sink {
    pub fn new(width: u32, height: u32, _device: Option<String>) -> Self {
        Sink {
            width,
            height,
            mapping: None,
            yuyv: vec![0u8; (width * height * 2) as usize],
            next_open: Instant::now(),
            warned: false,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width, height);
        self.yuyv = vec![0u8; (width * height * 2) as usize];
    }

    pub fn poll(&mut self, shared: &Shared, notify: &dyn Fn()) {
        if self.mapping.is_some() || Instant::now() < self.next_open {
            return;
        }
        self.next_open = Instant::now() + Duration::from_secs(3);
        match Mapping::create() {
            Ok(mapping) => {
                self.mapping = Some(mapping);
                let installed = Registration::dll().is_some();
                if !installed {
                    eprintln!("The Akuku camera is not installed. Install Akuku with AkukuSetup.exe from https://filiposki54.github.io/akuku/");
                }
                shared.set_camera_device(installed.then(|| akuku_camera::NAME.to_string()));
                notify();
            }
            Err(e) if !self.warned => {
                eprintln!("Could not share frames with the Akuku camera: {e}");
                self.warned = true;
            }
            Err(_) => {}
        }
    }

    pub fn write(&mut self, pixels: &[u32], _shared: &Shared, _notify: &dyn Fn()) {
        let Some(mapping) = &mut self.mapping else { return };
        if self.width < 2
            || self.height < 1
            || self.width > MAX_WIDTH
            || self.height > MAX_HEIGHT
            || !self.width.is_multiple_of(2)
        {
            return;
        }
        Yuyv::convert(pixels, &mut self.yuyv);
        mapping.slot().publish(self.width, self.height, &self.yuyv);
    }
}
