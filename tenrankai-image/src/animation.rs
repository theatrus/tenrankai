//! Animated GIF and WebP images, resized and encoded as animated WebP.

use crate::error::ImageError;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::{LoopCount, Orientation};
use image::{
    AnimationDecoder, DynamicImage, Frame, Frames, ImageDecoder, ImageFormat, ImageResult,
};
use libwebp_sys as webp;
use std::io::Cursor;
use std::time::Duration;

/// How many pixels all frames of a result may have together: 10 seconds of
/// 1200 x 900 with 25 frames a second.
const MAX_PIXELS: u64 = 270_000_000;

struct Animation<'a> {
    frames: Frames<'a>,
    loops: LoopCount,
    orientation: Orientation,
}

fn open(data: &[u8]) -> ImageResult<Option<Animation<'_>>> {
    match image::guess_format(data)? {
        ImageFormat::Gif => {
            let decoder = GifDecoder::new(Cursor::new(data))?;
            Ok(Some(Animation {
                loops: decoder.loop_count(),
                orientation: Orientation::NoTransforms,
                frames: decoder.into_frames(),
            }))
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(data))?;
            if !decoder.has_animation() {
                return Ok(None);
            }
            Ok(Some(Animation {
                loops: decoder.loop_count(),
                orientation: decoder.orientation().unwrap_or(Orientation::NoTransforms),
                frames: decoder.into_frames(),
            }))
        }
        _ => Ok(None),
    }
}

/// Whether this is a GIF or WebP image with more than one frame.
pub fn is_animated(data: &[u8]) -> bool {
    open(data)
        .ok()
        .flatten()
        .is_some_and(|animation| animation.frames.take(2).flatten().count() == 2)
}

/// How long the frames of an animated image take once. None if it is not
/// animated.
pub fn animation_duration(data: &[u8]) -> Option<Duration> {
    let delays: Vec<u32> = open(data)
        .ok()??
        .frames
        .map_while(Result::ok)
        .map(|frame| delay_ms(&frame))
        .collect();
    let total = delays.iter().copied().map(u64::from).sum();
    (delays.len() > 1).then(|| Duration::from_millis(total))
}

/// Browsers show frames with a delay of 10 ms or less for 100 ms.
fn delay_ms(frame: &Frame) -> u32 {
    let (numerator, denominator) = frame.delay().numer_denom_ms();
    match numerator / denominator.max(1) {
        0..=10 => 100,
        delay => delay,
    }
}

/// Encode an animated image as animated WebP, after `prepare` has changed each
/// frame. It must give all of them the same size. Returns None for an image
/// that is not animated or has too many pixels.
pub fn encode_animated_webp<E: From<ImageError>>(
    data: &[u8],
    quality: f32,
    prepare: impl FnMut(DynamicImage) -> Result<DynamicImage, E>,
) -> Result<Option<Vec<u8>>, E> {
    encode_up_to(MAX_PIXELS, data, quality, prepare)
}

fn encode_up_to<E: From<ImageError>>(
    max_pixels: u64,
    data: &[u8],
    quality: f32,
    mut prepare: impl FnMut(DynamicImage) -> Result<DynamicImage, E>,
) -> Result<Option<Vec<u8>>, E> {
    let Some(animation) = open(data).map_err(ImageError::from)? else {
        return Ok(None);
    };
    let mut encoder: Option<Encoder> = None;
    let mut pixels = 0;
    for frame in animation.frames {
        let frame = match frame {
            Ok(frame) => frame,
            // Like a browser, show a damaged file up to the damage
            Err(e) if encoder.is_some() => {
                tracing::debug!("Animation ends early: {}", e);
                break;
            }
            Err(e) => return Err(ImageError::from(e).into()),
        };
        let delay = delay_ms(&frame);
        let mut image = DynamicImage::ImageRgba8(frame.into_buffer());
        image.apply_orientation(animation.orientation);
        let image = prepare(image)?;
        pixels += u64::from(image.width()) * u64::from(image.height());
        if pixels > max_pixels {
            return Ok(None);
        }
        let encoder = match &mut encoder {
            Some(encoder) => encoder,
            None => encoder.insert(Encoder::new(
                image.width(),
                image.height(),
                quality,
                animation.loops,
            )?),
        };
        encoder.add(&image, delay)?;
    }
    match encoder {
        Some(encoder) if encoder.frames > 1 => Ok(Some(encoder.finish()?)),
        _ => Ok(None),
    }
}

/// Encodes frame by frame, so that they are never all in memory.
struct Encoder {
    encoder: *mut webp::WebPAnimEncoder,
    config: webp::WebPConfig,
    size: (u32, u32),
    frames: usize,
    time_ms: i32,
}

impl Encoder {
    fn new(width: u32, height: u32, quality: f32, loops: LoopCount) -> Result<Self, ImageError> {
        let mut config = webp::WebPConfig::new().map_err(|()| failed("no configuration"))?;
        config.quality = quality;
        let abi_version = webp::WebPGetMuxABIVersion();
        let mut options = std::mem::MaybeUninit::<webp::WebPAnimEncoderOptions>::uninit();
        // SAFETY: the options are initialized if the call succeeds, and the
        // encoder copies them.
        let encoder = unsafe {
            if webp::WebPAnimEncoderOptionsInitInternal(options.as_mut_ptr(), abi_version) == 0 {
                return Err(failed("wrong version of libwebpmux"));
            }
            let mut options = options.assume_init();
            options.anim_params.loop_count = match loops {
                LoopCount::Infinite => 0,
                LoopCount::Finite(count) => count.get().min(65535) as i32,
            };
            webp::WebPAnimEncoderNewInternal(width as i32, height as i32, &options, abi_version)
        };
        if encoder.is_null() {
            return Err(failed("invalid size"));
        }
        Ok(Self {
            encoder,
            config,
            size: (width, height),
            frames: 0,
            time_ms: 0,
        })
    }

    fn add(&mut self, image: &DynamicImage, delay_ms: u32) -> Result<(), ImageError> {
        if (image.width(), image.height()) != self.size {
            return Err(failed("frames of different sizes"));
        }
        let rgba = image.to_rgba8();
        let mut picture = webp::WebPPicture::new().map_err(|()| failed("no picture"))?;
        picture.width = self.size.0 as i32;
        picture.height = self.size.1 as i32;
        picture.use_argb = 1;
        // SAFETY: the buffer has 4 bytes for each pixel of the picture, which
        // copies it and is freed whatever happens. The encoder is valid.
        let added = unsafe {
            let added =
                webp::WebPPictureImportRGBA(&mut picture, rgba.as_ptr(), (self.size.0 * 4) as i32)
                    != 0
                    && webp::WebPAnimEncoderAdd(
                        self.encoder,
                        &mut picture,
                        self.time_ms,
                        &self.config,
                    ) != 0;
            webp::WebPPictureFree(&mut picture);
            added
        };
        if !added {
            return Err(failed("could not add a frame"));
        }
        self.frames += 1;
        self.time_ms = self
            .time_ms
            .saturating_add(i32::try_from(delay_ms).unwrap_or(i32::MAX));
        Ok(())
    }

    fn finish(self) -> Result<Vec<u8>, ImageError> {
        let mut data = webp::WebPData {
            bytes: std::ptr::null(),
            size: 0,
        };
        // SAFETY: an empty frame tells the encoder when the last one ends. It
        // fills `data`, which is copied before it is freed.
        unsafe {
            let assembled = webp::WebPAnimEncoderAdd(
                self.encoder,
                std::ptr::null_mut(),
                self.time_ms,
                std::ptr::null(),
            ) != 0
                && webp::WebPAnimEncoderAssemble(self.encoder, &mut data) != 0
                && !data.bytes.is_null();
            let result = if assembled {
                Ok(std::slice::from_raw_parts(data.bytes, data.size).to_vec())
            } else {
                Err(failed("could not put the frames together"))
            };
            webp::WebPDataClear(&mut data);
            result
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made in `new` and deleted only here
        unsafe { webp::WebPAnimEncoderDelete(self.encoder) }
    }
}

fn failed(reason: &str) -> ImageError {
    ImageError::Processing(format!("Animated WebP: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Rgba, RgbaImage};

    const COLORS: [[u8; 4]; 3] = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 0, 0]];

    fn gif(frames: usize, delay_ms: u32) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = GifEncoder::new(&mut data);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for color in COLORS.into_iter().take(frames) {
            let image = RgbaImage::from_pixel(40, 20, Rgba(color));
            let delay = Delay::from_numer_denom_ms(delay_ms, 1);
            encoder
                .encode_frame(Frame::from_parts(image, 0, 0, delay))
                .unwrap();
        }
        drop(encoder);
        data
    }

    fn halved(image: DynamicImage) -> Result<DynamicImage, ImageError> {
        Ok(image.thumbnail_exact(20, 10))
    }

    fn frames(webp: &[u8]) -> Vec<(Rgba<u8>, (u32, u32), u32)> {
        let decoder = WebPDecoder::new(Cursor::new(webp)).unwrap();
        assert!(decoder.has_animation());
        assert!(matches!(decoder.loop_count(), LoopCount::Infinite));
        decoder
            .into_frames()
            .map(|frame| {
                let frame = frame.unwrap();
                let delay = frame.delay().numer_denom_ms();
                let image = frame.buffer();
                (
                    *image.get_pixel(9, 5),
                    image.dimensions(),
                    delay.0 / delay.1,
                )
            })
            .collect()
    }

    fn assert_shows_colors(webp: &[u8], count: usize, delay: u32) {
        let frames = frames(webp);
        assert_eq!(frames.len(), count);
        for ((pixel, size, shown), color) in frames.into_iter().zip(COLORS) {
            assert_eq!((size, shown), ((20, 10), delay));
            assert!(pixel[3] == color[3], "{pixel:?} {color:?}");
            let close = pixel.0.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 12);
            assert!(color[3] == 0 || close, "{pixel:?} {color:?}");
        }
    }

    #[test]
    fn keeps_frames_delays_and_transparency() {
        let gif = gif(3, 250);
        assert!(is_animated(&gif));
        assert_eq!(animation_duration(&gif), Some(Duration::from_millis(750)));
        let webp = encode_animated_webp(&gif, 85.0, halved).unwrap().unwrap();
        assert_shows_colors(&webp, 3, 250);

        assert!(is_animated(&webp));
        let again = encode_animated_webp(&webp, 85.0, Ok::<_, ImageError>)
            .unwrap()
            .unwrap();
        assert_shows_colors(&again, 3, 250);
    }

    #[test]
    fn frames_without_a_delay_are_as_slow_as_in_a_browser() {
        let gif = gif(3, 0);
        assert_eq!(animation_duration(&gif), Some(Duration::from_millis(300)));
        let webp = encode_animated_webp(&gif, 85.0, halved);
        assert_shows_colors(&webp.unwrap().unwrap(), 3, 100);
    }

    #[test]
    fn shows_a_damaged_file_up_to_the_damage() {
        let mut gif = gif(3, 250);
        gif.truncate(gif.len() - 12);
        assert_eq!(animation_duration(&gif), Some(Duration::from_millis(500)));
        let webp = encode_animated_webp(&gif, 85.0, halved);
        assert_shows_colors(&webp.unwrap().unwrap(), 2, 250);
    }

    #[test]
    fn leaves_still_and_too_large_images_alone() {
        let mut png = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(4, 4)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let mut webp = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(4, 4)
            .write_to(&mut webp, ImageFormat::WebP)
            .unwrap();
        for still in [gif(1, 250), png.into_inner(), webp.into_inner()] {
            assert!(!is_animated(&still));
            assert_eq!(animation_duration(&still), None);
            assert!(
                encode_animated_webp(&still, 85.0, halved)
                    .unwrap()
                    .is_none()
            );
        }
        assert!(!is_animated(b"not an image"));

        let encode = |max| encode_up_to(max, &gif(3, 250), 85.0, halved).unwrap();
        assert!(encode(600).is_some());
        assert!(encode(599).is_none());
    }
}
