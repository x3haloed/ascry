//! Replaceable video representation boundaries and the compatibility QOI path.

use std::error::Error;

use ascry_protocol::Codec;

pub struct RawFrame {
    pub width: u16,
    pub height: u16,
    pub rgb: Vec<u8>,
}

pub struct EncodedUpdate {
    pub codec: Codec,
    pub payload: Vec<u8>,
}

pub enum DecodedUpdate {
    Unchanged,
    FullRgb {
        width: u16,
        height: u16,
        rgb: Vec<u8>,
    },
    RegionRgb {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        rgb: Vec<u8>,
    },
}

/// Encodes current capture output without depending on transport or UI state.
pub trait VideoEncoder {
    /// Produces the next wire representation and updates encoder reference state.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed pixels or codec failure.
    fn encode(&mut self, frame: RawFrame) -> Result<EncodedUpdate, Box<dyn Error>>;
}

/// Decodes wire media without depending on transport or presentation APIs.
pub trait VideoDecoder {
    /// Decodes one update. Region placement remains explicit for the presenter.
    ///
    /// # Errors
    ///
    /// Returns an error for unsupported codecs or invalid payloads.
    fn decode(
        &mut self,
        codec: Codec,
        frame_width: u16,
        frame_height: u16,
        payload: &[u8],
    ) -> Result<DecodedUpdate, Box<dyn Error>>;
}

#[derive(Default)]
pub struct AdaptiveQoiEncoder {
    previous: Option<(u16, u16, Vec<u8>)>,
}

impl VideoEncoder for AdaptiveQoiEncoder {
    fn encode(&mut self, frame: RawFrame) -> Result<EncodedUpdate, Box<dyn Error>> {
        validate_rgb(frame.width, frame.height, &frame.rgb)?;
        let full =
            || qoi::encode_to_vec(&frame.rgb, u32::from(frame.width), u32::from(frame.height));
        let update = if let Some((_, _, old)) =
            self.previous
                .as_ref()
                .filter(|(old_width, old_height, old)| {
                    *old_width == frame.width
                        && *old_height == frame.height
                        && old.len() == frame.rgb.len()
                }) {
            if let Some((x, y, width, height)) =
                changed_bounds(old, &frame.rgb, frame.width, frame.height)
            {
                let mut region_rgb =
                    Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
                for row in y..y + height {
                    let start = (usize::from(row) * usize::from(frame.width) + usize::from(x)) * 3;
                    region_rgb.extend_from_slice(&frame.rgb[start..start + usize::from(width) * 3]);
                }
                let encoded_region =
                    qoi::encode_to_vec(&region_rgb, u32::from(width), u32::from(height))?;
                let mut region_payload = Vec::with_capacity(8 + encoded_region.len());
                for value in [x, y, width, height] {
                    region_payload.extend_from_slice(&value.to_be_bytes());
                }
                region_payload.extend_from_slice(&encoded_region);
                let full_payload = full()?;
                if region_payload.len() < full_payload.len() {
                    EncodedUpdate {
                        codec: Codec::QoiRgbRegion,
                        payload: region_payload,
                    }
                } else {
                    EncodedUpdate {
                        codec: Codec::QoiRgb,
                        payload: full_payload,
                    }
                }
            } else {
                EncodedUpdate {
                    codec: Codec::QoiRgb,
                    payload: Vec::new(),
                }
            }
        } else {
            EncodedUpdate {
                codec: Codec::QoiRgb,
                payload: full()?,
            }
        };
        self.previous = Some((frame.width, frame.height, frame.rgb));
        Ok(update)
    }
}

#[derive(Default)]
pub struct QoiDecoder;

impl VideoDecoder for QoiDecoder {
    fn decode(
        &mut self,
        codec: Codec,
        frame_width: u16,
        frame_height: u16,
        payload: &[u8],
    ) -> Result<DecodedUpdate, Box<dyn Error>> {
        if payload.is_empty() {
            return Ok(DecodedUpdate::Unchanged);
        }
        match codec {
            Codec::QoiRgb => {
                let rgb = qoi::decode_to_vec(payload)?.1;
                validate_rgb(frame_width, frame_height, &rgb)?;
                Ok(DecodedUpdate::FullRgb {
                    width: frame_width,
                    height: frame_height,
                    rgb,
                })
            }
            Codec::QoiRgbRegion => {
                if payload.len() < 8 {
                    return Err("region update is missing its rectangle".into());
                }
                let value = |offset| u16::from_be_bytes([payload[offset], payload[offset + 1]]);
                let (x, y, width, height) = (value(0), value(2), value(4), value(6));
                if width == 0
                    || height == 0
                    || x.checked_add(width).is_none_or(|edge| edge > frame_width)
                    || y.checked_add(height).is_none_or(|edge| edge > frame_height)
                {
                    return Err("region update lies outside the frame".into());
                }
                let rgb = qoi::decode_to_vec(&payload[8..])?.1;
                validate_rgb(width, height, &rgb)?;
                Ok(DecodedUpdate::RegionRgb {
                    x,
                    y,
                    width,
                    height,
                    rgb,
                })
            }
        }
    }
}

fn validate_rgb(width: u16, height: u16, rgb: &[u8]) -> Result<(), Box<dyn Error>> {
    let expected = usize::from(width)
        .checked_mul(usize::from(height))
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or("frame dimensions overflow")?;
    if width == 0 || height == 0 || rgb.len() != expected {
        return Err("RGB pixels do not match the declared dimensions".into());
    }
    Ok(())
}

fn changed_bounds(old: &[u8], new: &[u8], width: u16, height: u16) -> Option<(u16, u16, u16, u16)> {
    let mut minimum_x = width;
    let mut minimum_y = height;
    let mut maximum_x = 0;
    let mut maximum_y = 0;
    let mut changed = false;
    for y in 0..height {
        for x in 0..width {
            let offset = (usize::from(y) * usize::from(width) + usize::from(x)) * 3;
            if old[offset..offset + 3] != new[offset..offset + 3] {
                changed = true;
                minimum_x = minimum_x.min(x);
                minimum_y = minimum_y.min(y);
                maximum_x = maximum_x.max(x);
                maximum_y = maximum_y.max(y);
            }
        }
    }
    changed.then(|| {
        (
            minimum_x,
            minimum_y,
            maximum_x - minimum_x + 1,
            maximum_y - minimum_y + 1,
        )
    })
}

#[cfg(test)]
mod tests {
    use ascry_protocol::Codec;

    use super::{
        AdaptiveQoiEncoder, DecodedUpdate, QoiDecoder, RawFrame, VideoDecoder, VideoEncoder,
    };

    #[test]
    fn adaptive_updates_round_trip_static_small_and_full_changes() {
        let mut encoder = AdaptiveQoiEncoder::default();
        let mut decoder = QoiDecoder;
        let old = vec![0; 64 * 64 * 3];
        let initial = encoder
            .encode(RawFrame {
                width: 64,
                height: 64,
                rgb: old.clone(),
            })
            .unwrap();
        assert_eq!(initial.codec, Codec::QoiRgb);
        assert!(matches!(
            decoder
                .decode(initial.codec, 64, 64, &initial.payload)
                .unwrap(),
            DecodedUpdate::FullRgb { .. }
        ));

        let unchanged = encoder
            .encode(RawFrame {
                width: 64,
                height: 64,
                rgb: old.clone(),
            })
            .unwrap();
        assert!(unchanged.payload.is_empty());
        assert!(matches!(
            decoder
                .decode(unchanged.codec, 64, 64, &unchanged.payload)
                .unwrap(),
            DecodedUpdate::Unchanged
        ));

        let mut small = old.clone();
        small[(20 * 64 + 10) * 3..(20 * 64 + 10) * 3 + 3].copy_from_slice(&[255, 1, 2]);
        let region = encoder
            .encode(RawFrame {
                width: 64,
                height: 64,
                rgb: small,
            })
            .unwrap();
        assert_eq!(region.codec, Codec::QoiRgbRegion);
        assert!(matches!(
            decoder
                .decode(region.codec, 64, 64, &region.payload)
                .unwrap(),
            DecodedUpdate::RegionRgb {
                x: 10,
                y: 20,
                width: 1,
                height: 1,
                ..
            }
        ));

        let full_pixels = vec![255; 64 * 64 * 3];
        let full = encoder
            .encode(RawFrame {
                width: 64,
                height: 64,
                rgb: full_pixels,
            })
            .unwrap();
        assert_eq!(full.codec, Codec::QoiRgb);
    }

    #[test]
    fn decoder_rejects_invalid_dimensions_and_regions() {
        let mut decoder = QoiDecoder;
        assert!(
            decoder
                .decode(Codec::QoiRgbRegion, 64, 64, &[0, 63, 0, 63, 0, 2, 0, 2])
                .is_err()
        );
        assert!(
            AdaptiveQoiEncoder::default()
                .encode(RawFrame {
                    width: 2,
                    height: 2,
                    rgb: vec![0; 3]
                })
                .is_err()
        );
    }

    #[test]
    fn encoder_retains_the_owned_capture_buffer_without_copying() {
        let mut encoder = AdaptiveQoiEncoder::default();
        let pixels = vec![0; 16 * 16 * 3];
        let allocation = pixels.as_ptr();
        encoder
            .encode(RawFrame {
                width: 16,
                height: 16,
                rgb: pixels,
            })
            .unwrap();
        assert_eq!(encoder.previous.as_ref().unwrap().2.as_ptr(), allocation);
    }
}
