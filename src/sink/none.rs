use crate::shared::Shared;

pub struct Sink {
    size: (u32, u32),
}

impl Sink {
    pub fn new(width: u32, height: u32, _device: Option<String>) -> Self {
        Sink {
            size: (width, height),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
    }

    pub fn yuyv_mut(&mut self) -> Option<&mut [u8]> {
        None
    }

    pub fn fill_idle(&mut self) {}

    pub fn poll(&mut self, _shared: &Shared, _notify: &dyn Fn()) {}

    pub fn write(&mut self, _shared: &Shared, _notify: &dyn Fn()) {}
}
