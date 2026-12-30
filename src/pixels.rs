use crate::clip::{Jpeg, MAX_JPEG};
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, Limits};
use pulse_ui::egui::{Color32, ColorImage};
use std::{io::Cursor, ptr};
use windows::{
    Win32::{
        Graphics::Imaging::*,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_END, STREAM_SEEK_SET,
                StructuredStorage::{CreateStreamOnHGlobal, PROPBAG2},
            },
            Variant::VARIANT,
        },
    },
    core::{PWSTR, w},
};

pub struct Encoder(IWICImagingFactory);

impl Encoder {
    pub fn new() -> Result<Self> {
        Ok(Self(unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?
        }))
    }

    pub fn encode(&self, [w, h]: [usize; 2], bgr: &[u8], quality: u8) -> Result<Jpeg> {
        ensure!(bgr.len() == w * h * 3, "Incorrect image buffer length");
        unsafe {
            let stream = CreateStreamOnHGlobal(Default::default(), true)?;
            let encoder = self
                .0
                .CreateEncoder(&GUID_ContainerFormatJpeg, ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let (mut frame, mut options) = (None, None);
            encoder.CreateNewFrame(&mut frame, &mut options)?;
            let frame = frame.context("Windows JPEG encoder has no frame")?;
            let options = options.context("JPEG settings unavailable")?;
            let quality_name = PROPBAG2 {
                pstrName: PWSTR(w!("ImageQuality").as_ptr().cast_mut()),
                ..Default::default()
            };
            options.Write(1, &quality_name, &VARIANT::from(f32::from(quality) / 100.))?;
            frame.Initialize(&options)?;
            frame.SetSize(w as u32, h as u32)?;
            let mut format = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut format)?;
            ensure!(
                format == GUID_WICPixelFormat24bppBGR,
                "Unsupported JPEG pixel format"
            );
            frame.WritePixels(h as u32, w as u32 * 3, bgr)?;
            frame.Commit()?;
            encoder.Commit()?;
            let mut size = 0;
            stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
            ensure!(
                (4..=MAX_JPEG as u64).contains(&size),
                "Abnormal JPEG size; lower the capture resolution"
            );
            stream.Seek(0, STREAM_SEEK_SET, None)?;
            let mut read = 0;
            let mut bytes = vec![0; size as usize];
            stream
                .Read(bytes.as_mut_ptr().cast(), size as u32, Some(&mut read))
                .ok()?;
            ensure!(read == size as u32, "Incomplete JPEG image");
            Ok(bytes.into())
        }
    }
}

pub fn decode(jpeg: &[u8], size: [usize; 2]) -> Result<ColorImage> {
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(size[0] as u32);
    limits.max_image_height = Some(size[1] as u32);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode()?.into_rgb8();
    ensure!(
        decoded.dimensions() == (size[0] as u32, size[1] as u32),
        "JPEG dimensions do not match the video"
    );
    Ok(ColorImage::from_rgb(size, &decoded))
}

pub fn preview(bgr: &[u8], [w, h]: [usize; 2]) -> ColorImage {
    let step = w.max(h).div_ceil(900);
    let size = [w.div_ceil(step), h.div_ceil(step)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for row in bgr.chunks_exact(w * 3).step_by(step) {
        pixels.extend(
            row.as_chunks::<3>()
                .0
                .iter()
                .step_by(step)
                .map(|&[b, g, r]| Color32::from_rgb(r, g, b)),
        );
    }
    ColorImage::new(size, pixels)
}

fn axis(index: usize, from: usize, to: usize) -> (usize, usize, u32) {
    let x = ((index * 2 + 1) * from * 128 / to).saturating_sub(128);
    (x / 256, (x / 256 + 1).min(from - 1), (x & 255) as u32)
}

// Sample just the content rows, not the uninitialized padding in a D3D texture.
// The AVI canvas is fixed; a source changing aspect ratio is letterboxed.
pub fn fit<'a>(
    [w, h]: [usize; 2],
    [cw, ch]: [usize; 2],
    row: impl Fn(usize) -> &'a [[u8; 4]],
) -> Vec<u8> {
    let (dw, dh) = if cw * h > ch * w {
        ((ch * w / h).max(1), ch)
    } else {
        (cw, (cw * h / w).max(1))
    };
    let left = (cw - dw) / 2;
    let top = (ch - dh) / 2;
    let mut bgr = vec![0; cw * ch * 3];
    let xs: Vec<_> = (0..dw).map(|x| axis(x, w, dw)).collect();
    let mix = |a: u32, b: u32, t: u32| a * (256 - t) + b * t;
    for y in 0..dh {
        let (y0, y1, fy) = axis(y, h, dh);
        let (a, b) = (row(y0), row(y1));
        let start = ((y + top) * cw + left) * 3;
        let output = bgr[start..start + dw * 3].as_chunks_mut::<3>().0;
        if w == dw && h == dh {
            for (dst, src) in output.iter_mut().zip(a) {
                if src[3] != 0 {
                    dst.copy_from_slice(&src[..3]);
                }
            }
        } else {
            for (dst, &(x0, x1, fx)) in output.iter_mut().zip(&xs) {
                for (i, v) in dst.iter_mut().enumerate() {
                    let channel = |p: [u8; 4]| if p[3] == 0 { 0 } else { u32::from(p[i]) };
                    let upper = mix(channel(a[x0]), channel(a[x1]), fx);
                    let lower = mix(channel(b[x0]), channel(b[x1]), fx);
                    *v = ((mix(upper, lower, fy) + 32768) >> 16) as u8;
                }
            }
        }
    }
    bgr
}

#[test]
fn scale_preserves_orientation_masks_transparency_and_letterboxes() {
    let input = [[0, 0, 255, 255], [100, 100, 255, 0]];
    let pixels = fit([2, 1], [4, 4], |_| &input);
    let preview = preview(&pixels, [4, 4]);
    assert_eq!(preview[(0, 0)], Color32::BLACK);
    assert_eq!(preview[(0, 1)], Color32::RED);
    assert_eq!(preview[(3, 2)], Color32::BLACK);
    assert_eq!(preview[(0, 3)], Color32::BLACK);
    assert!(preview[(1, 1)].r() > preview[(2, 1)].r());
}
