//! Use the same rolling history, indexed AVI layout and WGC stream as Replay.
#[path = r"..\..\..\src\clip.rs"]
pub mod clip;
pub mod pixels;
pub mod source;
#[path = r"..\..\..\src\wgc.rs"]
pub mod wgc;

impl clip::Clip {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub mod avi {
    // The classic codec tests read channels from a UI color; this decoder returns RGB.
    #[cfg(test)]
    trait Channels {
        fn r(&self) -> u8;
        fn g(&self) -> u8;
    }
    #[cfg(test)]
    impl Channels for image::Rgb<u8> {
        fn r(&self) -> u8 {
            self[0]
        }
        fn g(&self) -> u8 {
            self[1]
        }
    }

    include!(r"..\..\..\src\avi.rs");
}
