/// A tightly packed BGRA8 image.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Image {
    pub fn pixels(&self) -> &[[u8; 4]] {
        self.bgra.as_chunks().0
    }

    pub fn pixels_mut(&mut self) -> &mut [[u8; 4]] {
        self.bgra.as_chunks_mut().0
    }
}
