//! macOS-only hardware decoding; Linux/Windows retain portable `OpenH264`.
//! Hardware use is required and verified. Presentation still uses copied RGB.
#![allow(unsafe_code, reason = "audited VideoToolbox decoder FFI boundary")]
use ascry_media::{DecodedUpdate, VideoDecoder};
use ascry_protocol::Codec;
use std::{error::Error, ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn ascry_vtd_open(
        sps: *const u8,
        sps_len: usize,
        pps: *const u8,
        pps_len: usize,
        status: *mut i32,
    ) -> *mut c_void;
    fn ascry_vtd_matches_dimensions(handle: *mut c_void, width: u32, height: u32) -> i32;
    fn ascry_vtd_decode(
        handle: *mut c_void,
        bytes: *const u8,
        length: usize,
        rgb: *mut u32,
        width: u32,
        height: u32,
    ) -> i32;
    fn ascry_vtd_close(handle: *mut c_void);
}

#[derive(Default)]
pub struct HardwareDecoder {
    handle: Option<NonNull<c_void>>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}
impl Drop for HardwareDecoder {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            unsafe { ascry_vtd_close(handle.as_ptr()) };
        }
    }
}

fn annex_b_units(bytes: &[u8]) -> Result<Vec<&[u8]>, Box<dyn Error>> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let length = if bytes[index..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if bytes[index..].starts_with(&[0, 0, 1]) {
            3
        } else {
            index += 1;
            continue;
        };
        starts.push((index, index + length));
        index += length;
    }
    if starts
        .first()
        .is_none_or(|(start, _)| bytes[..*start].iter().any(|b| *b != 0))
    {
        return Err("H.264 access unit is not Annex B".into());
    }
    let mut units = Vec::new();
    for (i, (_, start)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(bytes.len(), |(end, _)| *end);
        let mut unit = &bytes[*start..end];
        while unit.last() == Some(&0) {
            unit = &unit[..unit.len() - 1];
        }
        if unit.is_empty() {
            return Err("empty H.264 NAL unit".into());
        }
        units.push(unit);
    }
    Ok(units)
}

impl VideoDecoder for HardwareDecoder {
    fn decode(
        &mut self,
        codec: Codec,
        width: u16,
        height: u16,
        payload: &[u8],
    ) -> Result<DecodedUpdate, Box<dyn Error>> {
        if codec != Codec::H264 {
            return Err("VideoToolbox decoder requires H.264".into());
        }
        if payload.is_empty() {
            return Ok(DecodedUpdate::Unchanged);
        }
        let units = annex_b_units(payload)?;
        let mut changed = false;
        let mut avcc = Vec::with_capacity(payload.len());
        for unit in units {
            let target = match unit[0] & 31 {
                7 => Some(&mut self.sps),
                8 => Some(&mut self.pps),
                _ => None,
            };
            if let Some(target) = target {
                if target.as_slice() != unit {
                    *target = unit.to_vec();
                    changed = true;
                }
            } else {
                avcc.extend_from_slice(&u32::try_from(unit.len())?.to_be_bytes());
                avcc.extend_from_slice(unit);
            }
        }
        if changed {
            if let Some(handle) = self.handle.take() {
                unsafe { ascry_vtd_close(handle.as_ptr()) };
            }
        }
        if self.handle.is_none() {
            if self.sps.is_empty() || self.pps.is_empty() {
                return Err("hardware decoder requires initial SPS/PPS".into());
            }
            let mut status = 0;
            self.handle = NonNull::new(unsafe {
                ascry_vtd_open(
                    self.sps.as_ptr(),
                    self.sps.len(),
                    self.pps.as_ptr(),
                    self.pps.len(),
                    &raw mut status,
                )
            });
            if self.handle.is_none() {
                return Err(format!("hardware VideoToolbox decoder unavailable: {status}").into());
            }
            eprintln!("decoder_backend=macos-videotoolbox hardware_verified=true");
        }
        if width == 0 || height == 0 {
            return Err("invalid decoded dimensions".into());
        }
        if unsafe {
            ascry_vtd_matches_dimensions(
                self.handle.expect("initialized decoder").as_ptr(),
                u32::from(width),
                u32::from(height),
            )
        } == 0
        {
            return Err("H.264 parameter dimensions do not match the frame header".into());
        }
        let length = usize::from(width)
            .checked_mul(usize::from(height))
            .ok_or("decoded dimensions overflow")?;
        let mut rgb = vec![0; length];
        let status = unsafe {
            ascry_vtd_decode(
                self.handle.expect("initialized decoder").as_ptr(),
                avcc.as_ptr(),
                avcc.len(),
                rgb.as_mut_ptr(),
                u32::from(width),
                u32::from(height),
            )
        };
        if status != 0 {
            return Err(format!("VideoToolbox decode failed: {status}").into());
        }
        Ok(DecodedUpdate::FullRgb32 {
            width,
            height,
            pixels: rgb,
        })
    }
}

/// Prefer hardware on macOS, falling back only before a reference stream begins.
/// Later decode errors remain explicit: switching codecs mid-GOP would corrupt state.
pub struct AutomaticDecoder {
    decoder: AutomaticState,
}
enum AutomaticState {
    FirstFrame,
    Hardware(HardwareDecoder),
    Software(ascry_media::H264Decoder),
}
impl Default for AutomaticDecoder {
    fn default() -> Self {
        Self {
            decoder: AutomaticState::FirstFrame,
        }
    }
}
impl VideoDecoder for AutomaticDecoder {
    fn decode(
        &mut self,
        codec: Codec,
        width: u16,
        height: u16,
        payload: &[u8],
    ) -> Result<DecodedUpdate, Box<dyn Error>> {
        if payload.is_empty() {
            if codec != Codec::H264 {
                return Err("macOS decoder requires H.264".into());
            }
            return Ok(DecodedUpdate::Unchanged);
        }
        if matches!(self.decoder, AutomaticState::FirstFrame) {
            let mut hardware = HardwareDecoder::default();
            match hardware.decode(codec, width, height, payload) {
                Ok(update) => {
                    self.decoder = AutomaticState::Hardware(hardware);
                    return Ok(update);
                }
                Err(error) => {
                    eprintln!(
                        "macOS hardware decoder could not start: {error}; using portable OpenH264"
                    );
                    self.decoder = AutomaticState::Software(ascry_media::H264Decoder::new()?);
                }
            }
        }
        match &mut self.decoder {
            AutomaticState::Hardware(decoder) => decoder.decode(codec, width, height, payload),
            AutomaticState::Software(decoder) => decoder.decode(codec, width, height, payload),
            AutomaticState::FirstFrame => unreachable!("selected decoder on first image"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn annex_b_handles_mixed_prefixes_and_rejects_bad_boundaries() {
        assert_eq!(
            annex_b_units(&[0, 0, 0, 1, 0x67, 2, 0, 0, 1, 0x68, 3]).unwrap(),
            vec![&[0x67, 2][..], &[0x68, 3][..]]
        );
        for bad in [
            &[][..],
            &[1, 2, 3][..],
            &[0, 0, 1][..],
            &[4, 0, 0, 1, 7][..],
        ] {
            assert!(annex_b_units(bad).is_err());
        }
    }
    #[test]
    fn unchanged_does_not_initialize_hardware() {
        let mut decoder = HardwareDecoder::default();
        assert!(matches!(
            decoder.decode(Codec::H264, 10, 10, &[]).unwrap(),
            DecodedUpdate::Unchanged
        ));
        assert!(decoder.handle.is_none());
    }
}
