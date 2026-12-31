use crate::clip::{Jpeg, MAX_JPEG};
use anyhow::{Context, Result, ensure};
use image::{ImageFormat, ImageReader, Limits, RgbImage};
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
        ensure!(
            w <= 1920 && h <= 1920 && bgr.len() == w * h * 3,
            "Incorrect image buffer length"
        );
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
                "Abnormal JPEG size; reduce resolution"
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

pub fn check_picture(jpeg: &[u8], size: [usize; 2]) -> Result<()> {
    let dimensions =
        ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg).into_dimensions()?;
    ensure!(
        dimensions == (size[0] as u32, size[1] as u32),
        "JPEG dimensions do not match the video"
    );
    Ok(())
}

pub fn decode(jpeg: &[u8], size: [usize; 2]) -> Result<RgbImage> {
    check_picture(jpeg, size)?;
    let mut input = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    let mut limits = Limits::default();
    limits.max_image_width = Some(size[0] as u32);
    limits.max_image_height = Some(size[1] as u32);
    limits.max_alloc = Some(32 * 1024 * 1024);
    input.limits(limits);
    Ok(input.decode()?.into_rgb8())
}

fn sample(i: usize, from: usize, to: usize) -> (usize, usize, u32) {
    let center = ((2 * i + 1) * from * 128 / to).saturating_sub(128);
    (
        center / 256,
        (center / 256 + 1).min(from - 1),
        (center & 255) as u32,
    )
}

// The mapped GPU rows may have padding; convert only visible, nontransparent pixels.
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
    let (left, top) = ((cw - dw) / 2, (ch - dh) / 2);
    let mut bgr = vec![0; cw * ch * 3];
    let xs: Vec<_> = (0..dw).map(|i| sample(i, w, dw)).collect();
    let mix = |a: u32, b: u32, t: u32| a * (256 - t) + b * t;
    for y in 0..dh {
        let start = ((y + top) * cw + left) * 3;
        let output = bgr[start..start + dw * 3].as_chunks_mut::<3>().0;
        if w == dw && h == dh {
            for (pixel, src) in output.iter_mut().zip(row(y)) {
                if src[3] != 0 {
                    pixel.copy_from_slice(&src[..3]);
                }
            }
            continue;
        }
        let (y0, y1, fy) = sample(y, h, dh);
        let (a, b) = (row(y0), row(y1));
        for (pixel, &(l, r, fx)) in output.iter_mut().zip(&xs) {
            for (i, value) in pixel.iter_mut().enumerate() {
                let channel = |p: [u8; 4]| if p[3] == 0 { 0 } else { u32::from(p[i]) };
                let upper = mix(channel(a[l]), channel(a[r]), fx);
                let lower = mix(channel(b[l]), channel(b[r]), fx);
                *value = ((mix(upper, lower, fy) + 32768) >> 16) as u8;
            }
        }
    }
    bgr
}

#[test]
fn portrait_source_is_centered_and_transparency_is_masked() {
    let picture = fit([1, 2], [4, 4], |y| {
        if y == 0 {
            &[[1, 2, 255, 255]]
        } else {
            &[[255, 255, 255, 0]]
        }
    });
    assert_eq!(&picture[..6], &[0, 0, 0, 1, 2, 255]);
    assert_eq!(&picture[36..], &[0; 12]);
}
