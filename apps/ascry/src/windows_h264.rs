#![allow(
    unsafe_code,
    unsafe_op_in_unsafe_fn,
    reason = "audited D3D11 and Media Foundation production media boundary"
)]

use std::error::Error;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use ascry_capture::D3d11CaptureFrame;
use ascry_media::EncodedUpdate;
use ascry_protocol::Codec;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFTransform,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, METransformHaveOutput, METransformNeedInput,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC_UNLOCK,
    MF_VERSION, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, eAVEncCommonRateControlMode_CBR,
    eAVEncH264VProfile_Base,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_UI4};
use windows::core::Interface as _;

pub struct HardwareH264Encoder {
    width: u16,
    height: u16,
    converter: Nv12Converter,
    activation: IMFActivate,
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    output_stream: MFT_OUTPUT_STREAM_INFO,
    sample_duration: i64,
    bitrate: u32,
    frame_index: i64,
    needs_keyframe: bool,
    startup_attempt_limit: u16,
    _media_foundation: MediaFoundation,
}

struct MediaFoundation;

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct Nv12Converter {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
}

impl HardwareH264Encoder {
    pub fn new(
        first: &D3d11CaptureFrame,
        bitrate: u32,
        maximum_fps: u8,
    ) -> Result<Self, Box<dyn Error>> {
        if first.width == 0
            || first.height == 0
            || first.width % 2 != 0
            || first.height % 2 != 0
            || bitrate == 0
            || maximum_fps == 0
        {
            return Err(
                "hardware H.264 requires nonzero even dimensions, bitrate, and cadence".into(),
            );
        }
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            match Self::new_started(first, bitrate, maximum_fps) {
                Ok(encoder) => Ok(encoder),
                Err(error) => {
                    let _ = MFShutdown();
                    Err(error)
                }
            }
        }
    }

    unsafe fn new_started(
        first: &D3d11CaptureFrame,
        bitrate: u32,
        maximum_fps: u8,
    ) -> Result<Self, Box<dyn Error>> {
        let converter = Nv12Converter::new(first, maximum_fps)?;
        let (activation, transform) = activate_encoder()?;
        let attributes = transform.GetAttributes()?;
        let async_unlock = MF_TRANSFORM_ASYNC_UNLOCK;
        attributes.SetUINT32(&raw const async_unlock, 1)?;
        let mut reset_token = 0;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut manager)?;
        let manager = manager.ok_or("Media Foundation returned no DXGI device manager")?;
        manager.ResetDevice(&first.device, reset_token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        set_codec_u32(
            &transform,
            CODECAPI_AVEncCommonRateControlMode,
            u32::try_from(eAVEncCommonRateControlMode_CBR.0)?,
        )?;
        set_codec_u32(
            &transform,
            CODECAPI_AVEncMPVGOPSize,
            u32::from(maximum_fps) * 2,
        )?;
        configure_types(&transform, first.width, first.height, bitrate, maximum_fps)?;
        let output_stream = transform.GetOutputStreamInfo(0)?;
        let events: IMFMediaEventGenerator = transform.cast()?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(Self {
            width: first.width,
            height: first.height,
            converter,
            activation,
            transform,
            events,
            output_stream,
            sample_duration: 10_000_000_i64 / i64::from(maximum_fps),
            bitrate,
            frame_index: 0,
            needs_keyframe: true,
            startup_attempt_limit: u16::from(maximum_fps) * 3,
            _media_foundation: MediaFoundation,
        })
    }

    pub fn encode(&mut self, frame: &D3d11CaptureFrame) -> Result<EncodedUpdate, Box<dyn Error>> {
        if (frame.width, frame.height) != (self.width, self.height) {
            return Err("desktop dimensions changed during a hardware H.264 session".into());
        }
        unsafe {
            for _ in 0..self.startup_attempt_limit.max(1) {
                let payload = self.encode_one(frame)?;
                if !self.needs_keyframe || is_random_access_point(&payload) {
                    self.needs_keyframe = false;
                    return Ok(EncodedUpdate {
                        codec: Codec::H264,
                        payload,
                    });
                }
            }
            Err("hardware encoder did not produce a random-access frame at session start".into())
        }
    }

    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Box<dyn Error>> {
        if bitrate == 0 {
            return Err("hardware H.264 bitrate must be nonzero".into());
        }
        if bitrate == self.bitrate {
            return Ok(());
        }
        unsafe {
            set_codec_u32(&self.transform, CODECAPI_AVEncCommonMeanBitRate, bitrate)?;
        }
        self.bitrate = bitrate;
        Ok(())
    }

    unsafe fn encode_one(&mut self, frame: &D3d11CaptureFrame) -> Result<Vec<u8>, Box<dyn Error>> {
        let texture = self.converter.convert(frame, self.frame_index)?;
        let sample = surface_sample(
            &texture,
            self.frame_index * self.sample_duration,
            self.sample_duration,
        )?;
        let mut submitted = false;
        loop {
            let event = self
                .events
                .GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())?;
            event.GetStatus()?.ok()?;
            let event_type = event.GetType()?;
            if event_type == METransformNeedInput.0 as u32 && !submitted {
                if self.needs_keyframe {
                    force_next_keyframe(&self.transform)?;
                }
                self.transform.ProcessInput(0, &sample, 0)?;
                submitted = true;
            } else if event_type == METransformHaveOutput.0 as u32 {
                if !submitted {
                    return Err("hardware encoder requested output before accepting input".into());
                }
                let payload = take_output(&self.transform, &self.output_stream)?;
                self.frame_index = self.frame_index.wrapping_add(1);
                return Ok(payload);
            }
        }
    }
}

unsafe fn force_next_keyframe(transform: &IMFTransform) -> Result<(), Box<dyn Error>> {
    set_codec_u32(transform, CODECAPI_AVEncVideoForceKeyFrame, 1)
}

unsafe fn set_codec_u32(
    transform: &IMFTransform,
    property: windows::core::GUID,
    property_value: u32,
) -> Result<(), Box<dyn Error>> {
    let codec_api: ICodecAPI = transform.cast()?;
    let value = VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_UI4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 {
                    ulVal: property_value,
                },
            }),
        },
    };
    codec_api.SetValue(&raw const property, &raw const value)?;
    Ok(())
}

fn is_random_access_point(payload: &[u8]) -> bool {
    let mut found = [false; 3];
    let mut index = 0;
    while index + 3 < payload.len() {
        let start_length = if payload[index..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if payload[index..].starts_with(&[0, 0, 1]) {
            3
        } else {
            index += 1;
            continue;
        };
        if let Some(header) = payload.get(index + start_length) {
            match header & 0x1f {
                5 => found[0] = true,
                7 => found[1] = true,
                8 => found[2] = true,
                _ => {}
            }
        }
        index += start_length + 1;
    }
    found.into_iter().all(|value| value)
}

impl Drop for HardwareH264Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.activation.ShutdownObject();
        }
    }
}

impl Nv12Converter {
    unsafe fn new(first: &D3d11CaptureFrame, fps: u8) -> Result<Self, Box<dyn Error>> {
        let video_device: ID3D11VideoDevice = first.device.cast()?;
        let video_context: ID3D11VideoContext = first.device.GetImmediateContext()?.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: u32::from(fps),
            Denominator: 1,
        };
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: u32::from(first.width),
            InputHeight: u32::from(first.height),
            OutputFrameRate: rate,
            OutputWidth: u32::from(first.width),
            OutputHeight: u32::from(first.height),
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let enumerator = video_device.CreateVideoProcessorEnumerator(&raw const content_desc)?;
        let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: u32::from(first.width),
            Height: u32::from(first.height),
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: u32::try_from((D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER).0)?,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous:
                windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
        };
        let mut outputs = Vec::with_capacity(8);
        for _ in 0..8 {
            let mut texture = None;
            first
                .device
                .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))?;
            let texture = texture.ok_or("D3D11 returned no NV12 output texture")?;
            let mut view = None;
            video_device.CreateVideoProcessorOutputView(
                &texture,
                &enumerator,
                &raw const view_desc,
                Some(&raw mut view),
            )?;
            outputs.push((texture, view.ok_or("D3D11 returned no video output view")?));
        }
        Ok(Self {
            video_device,
            video_context,
            enumerator,
            processor,
            outputs,
        })
    }

    unsafe fn convert(
        &self,
        frame: &D3d11CaptureFrame,
        output_index: i64,
    ) -> Result<ID3D11Texture2D, Box<dyn Error>> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous:
                windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
        };
        let mut input_view = None;
        self.video_device.CreateVideoProcessorInputView(
            &frame.texture,
            &self.enumerator,
            &raw const desc,
            Some(&raw mut input_view),
        )?;
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(
                input_view.ok_or("D3D11 returned no video input view")?,
            )),
            ..Default::default()
        };
        let surface_index = usize::try_from(output_index)? % self.outputs.len();
        let (output_texture, output_view) = &self.outputs[surface_index];
        self.video_context.VideoProcessorBlt(
            &self.processor,
            output_view,
            u32::try_from(output_index)?,
            &[stream],
        )?;
        Ok(output_texture.clone())
    }
}

unsafe fn activate_encoder() -> Result<(IMFActivate, IMFTransform), Box<dyn Error>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut activations: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&raw const input),
        Some(&raw const output),
        &raw mut activations,
        &raw mut count,
    )?;
    if activations.is_null() || count == 0 {
        return Err("Windows reported no hardware NV12-to-H.264 encoder".into());
    }
    let slots = std::slice::from_raw_parts_mut(activations, count as usize);
    let activation = slots[0]
        .take()
        .ok_or("hardware encoder activation was empty")?;
    for slot in &mut slots[1..] {
        drop(slot.take());
    }
    CoTaskMemFree(Some(activations.cast::<c_void>()));
    let transform = activation.ActivateObject()?;
    Ok((activation, transform))
}

unsafe fn configure_types(
    transform: &IMFTransform,
    width: u16,
    height: u16,
    bitrate: u32,
    fps: u8,
) -> Result<(), Box<dyn Error>> {
    let major_type_attribute = MF_MT_MAJOR_TYPE;
    let subtype_attribute = MF_MT_SUBTYPE;
    let frame_size_attribute = MF_MT_FRAME_SIZE;
    let frame_rate_attribute = MF_MT_FRAME_RATE;
    let pixel_aspect_attribute = MF_MT_PIXEL_ASPECT_RATIO;
    let interlace_attribute = MF_MT_INTERLACE_MODE;
    let bitrate_attribute = MF_MT_AVG_BITRATE;
    let profile_attribute = MF_MT_MPEG2_PROFILE;
    let video_type = MFMediaType_Video;
    let h264_type = MFVideoFormat_H264;
    let nv12_type = MFVideoFormat_NV12;
    let frame_size = u64::from(width) << 32 | u64::from(height);
    let frame_rate = u64::from(fps) << 32 | 1;
    let pixel_aspect = 1_u64 << 32 | 1;
    let output = MFCreateMediaType()?;
    output.SetGUID(&raw const major_type_attribute, &raw const video_type)?;
    output.SetGUID(&raw const subtype_attribute, &raw const h264_type)?;
    output.SetUINT64(&raw const frame_size_attribute, frame_size)?;
    output.SetUINT64(&raw const frame_rate_attribute, frame_rate)?;
    output.SetUINT64(&raw const pixel_aspect_attribute, pixel_aspect)?;
    output.SetUINT32(
        &raw const interlace_attribute,
        u32::try_from(MFVideoInterlace_Progressive.0)?,
    )?;
    output.SetUINT32(&raw const bitrate_attribute, bitrate)?;
    output.SetUINT32(
        &raw const profile_attribute,
        u32::try_from(eAVEncH264VProfile_Base.0)?,
    )?;
    transform.SetOutputType(0, &output, 0)?;
    let input = MFCreateMediaType()?;
    input.SetGUID(&raw const major_type_attribute, &raw const video_type)?;
    input.SetGUID(&raw const subtype_attribute, &raw const nv12_type)?;
    input.SetUINT64(&raw const frame_size_attribute, frame_size)?;
    input.SetUINT64(&raw const frame_rate_attribute, frame_rate)?;
    input.SetUINT64(&raw const pixel_aspect_attribute, pixel_aspect)?;
    input.SetUINT32(
        &raw const interlace_attribute,
        u32::try_from(MFVideoInterlace_Progressive.0)?,
    )?;
    transform.SetInputType(0, &input, 0)?;
    Ok(())
}

unsafe fn surface_sample(
    texture: &ID3D11Texture2D,
    time: i64,
    duration: i64,
) -> Result<windows::Win32::Media::MediaFoundation::IMFSample, Box<dyn Error>> {
    let iid = ID3D11Texture2D::IID;
    let buffer = MFCreateDXGISurfaceBuffer(&raw const iid, texture, 0, false)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(time)?;
    sample.SetSampleDuration(duration)?;
    Ok(sample)
}

unsafe fn take_output(
    transform: &IMFTransform,
    stream: &MFT_OUTPUT_STREAM_INFO,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let sample = if stream.dwFlags & u32::try_from(MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0)? == 0 {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&MFCreateMemoryBuffer(stream.cbSize.max(1))?)?;
        Some(sample)
    } else {
        None
    };
    let mut output = MFT_OUTPUT_DATA_BUFFER {
        dwStreamID: 0,
        pSample: ManuallyDrop::new(sample),
        dwStatus: 0,
        pEvents: ManuallyDrop::new(None),
    };
    let mut status = 0;
    transform.ProcessOutput(0, std::slice::from_mut(&mut output), &raw mut status)?;
    let sample = ManuallyDrop::take(&mut output.pSample)
        .ok_or("hardware encoder produced no output sample")?;
    drop(ManuallyDrop::take(&mut output.pEvents));
    let buffer = sample.ConvertToContiguousBuffer()?;
    let mut bytes = std::ptr::null_mut();
    let mut length = 0;
    buffer.Lock(&raw mut bytes, None, Some(&raw mut length))?;
    let payload = std::slice::from_raw_parts(bytes, usize::try_from(length)?).to_vec();
    buffer.Unlock()?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::is_random_access_point;

    #[test]
    fn requires_parameter_sets_and_an_idr_at_session_start() {
        let inter_frame = [0, 0, 0, 1, 0x09, 0, 0, 1, 0x41];
        assert!(!is_random_access_point(&inter_frame));

        let random_access = [0, 0, 0, 1, 0x67, 0, 0, 1, 0x68, 0, 0, 0, 1, 0x65];
        assert!(is_random_access_point(&random_access));
    }
}
