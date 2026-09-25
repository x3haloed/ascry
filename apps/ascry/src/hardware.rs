use std::error::Error;
use std::fmt;

pub struct CaptureConversionReport {
    pub backend: &'static str,
    pub width: u16,
    pub height: u16,
    pub frames: u16,
    pub changed_frames: u16,
    pub elapsed: std::time::Duration,
}

impl fmt::Display for CaptureConversionReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "capture_backend: {}", self.backend)?;
        writeln!(formatter, "conversion: d3d11-bgra-to-nv12-video-processor")?;
        writeln!(formatter, "dimensions: {}x{}", self.width, self.height)?;
        writeln!(formatter, "frames: {}", self.frames)?;
        writeln!(formatter, "changed_frames: {}", self.changed_frames)?;
        writeln!(
            formatter,
            "pipeline_fps: {:.2}",
            f64::from(self.frames) / self.elapsed.as_secs_f64()
        )?;
        write!(
            formatter,
            "elapsed_ms: {:.2}",
            self.elapsed.as_secs_f64() * 1_000.0
        )
    }
}

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited Media Foundation enumeration and COM allocation boundary"
    )
)]
pub fn probe_video_encoders() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "macos")]
    return probe_macos_video_encoders();

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return Err("hardware video encoder probing is implemented on macOS and Windows".into());

    #[cfg(target_os = "windows")]
    unsafe {
        use std::ffi::c_void;

        use windows::Win32::Media::MediaFoundation::{
            IMFActivate, IMFTransform, MF_SA_D3D11_AWARE, MF_VERSION, MFMediaType_Video,
            MFSTARTUP_FULL, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
            MFT_REGISTER_TYPE_INFO, MFT_TRANSFORM_CLSID_Attribute, MFTEnumEx, MFVideoFormat_H264,
            MFVideoFormat_NV12,
        };
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::core::PWSTR;

        struct MediaFoundation;
        impl Drop for MediaFoundation {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                }
            }
        }

        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let _media_foundation = MediaFoundation;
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
        println!("hardware_h264_encoders: {count}");
        if activations.is_null() {
            return Ok(());
        }
        let activation_slice = std::slice::from_raw_parts_mut(activations, count as usize);
        let friendly_name_attribute = MFT_FRIENDLY_NAME_Attribute;
        let clsid_attribute = MFT_TRANSFORM_CLSID_Attribute;
        let d3d11_aware_attribute = MF_SA_D3D11_AWARE;
        for (index, slot) in activation_slice.iter_mut().enumerate() {
            let Some(activation) = slot.take() else {
                continue;
            };
            let mut name_pointer = PWSTR::null();
            let mut name_length = 0;
            activation.GetAllocatedString(
                &raw const friendly_name_attribute,
                &raw mut name_pointer,
                &raw mut name_length,
            )?;
            let name = name_pointer.to_string()?;
            CoTaskMemFree(Some(name_pointer.as_ptr().cast::<c_void>()));
            let clsid = activation.GetGUID(&raw const clsid_attribute)?;
            let transform: IMFTransform = activation.ActivateObject()?;
            let d3d11_aware = transform
                .GetAttributes()
                .and_then(|attributes| attributes.GetUINT32(&raw const d3d11_aware_attribute))
                .unwrap_or(0)
                != 0;
            println!("encoder_{index}_name: {name}");
            println!("encoder_{index}_clsid: {clsid:?}");
            println!("encoder_{index}_d3d11_aware: {d3d11_aware}");
        }
        CoTaskMemFree(Some(activations.cast::<c_void>()));
        Ok(())
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code, reason = "audited VideoToolbox hardware capability query")]
fn probe_macos_video_encoders() -> Result<(), Box<dyn Error>> {
    unsafe extern "C" {
        fn ascry_vt_h264_hardware_probe(width: i32, height: i32, status: *mut i32) -> i32;
    }

    let mut any_supported = false;
    for (width, height) in [(1920, 1080), (2560, 1440), (3024, 1964), (3840, 2160)] {
        let mut status = 0_i32;
        let supported =
            unsafe { ascry_vt_h264_hardware_probe(width, height, &raw mut status) } != 0;
        any_supported |= supported;
        println!("hardware_h264_{width}x{height}: {supported}");
        if !supported {
            println!("hardware_h264_{width}x{height}_status: {status}");
        }
    }
    if !any_supported {
        return Err("VideoToolbox did not provide a hardware H.264 encoder".into());
    }
    Ok(())
}

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited Media Foundation sample and asynchronous transform boundary"
    )
)]
pub fn benchmark_h264(
    width: u16,
    height: u16,
    frame_count: u16,
    bitrate: u32,
) -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    return {
        let _ = (width, height, frame_count, bitrate);
        Err("hardware H.264 benchmarking is currently implemented on Windows".into())
    };

    #[cfg(target_os = "windows")]
    unsafe {
        windows_benchmark_h264(width, height, frame_count, bitrate)
    }
}

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited D3D11 video-processor diagnostic kept cohesive"
    )
)]
#[allow(
    clippy::too_many_lines,
    reason = "Windows implementation is one cohesive diagnostic boundary"
)]
pub fn benchmark_capture_conversion(frame_count: u16) -> Result<(), Box<dyn Error>> {
    let report = capture_conversion_report(frame_count)?;
    println!("{report}");
    Ok(())
}

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited D3D11 video-processor diagnostic boundary"
    )
)]
#[allow(
    clippy::too_many_lines,
    reason = "Windows implementation is one cohesive diagnostic boundary"
)]
pub fn capture_conversion_report(
    frame_count: u16,
) -> Result<CaptureConversionReport, Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    return {
        let _ = frame_count;
        Err("hardware capture conversion is currently implemented on Windows".into())
    };

    #[cfg(target_os = "windows")]
    unsafe {
        use std::mem::ManuallyDrop;
        use std::time::Instant;

        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
            D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_STREAM,
            D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
            D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11DeviceContext, ID3D11VideoContext,
            ID3D11VideoDevice,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
        };
        use windows::core::Interface as _;

        if frame_count == 0 {
            return Err("frame count must be greater than zero".into());
        }
        let mut capture = ascry_capture::open_d3d11_physical_console()?;
        let first = capture.capture_d3d11()?;
        let video_device: ID3D11VideoDevice = first.device.cast()?;
        let context: ID3D11DeviceContext = first.device.GetImmediateContext()?;
        let video_context: ID3D11VideoContext = context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: 60,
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
        let output_desc = D3D11_TEXTURE2D_DESC {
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
        let mut output_texture = None;
        first.device.CreateTexture2D(
            &raw const output_desc,
            None,
            Some(&raw mut output_texture),
        )?;
        let output_texture = output_texture.ok_or("D3D11 returned no NV12 output texture")?;
        let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous:
                windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
        };
        let mut output_view = None;
        video_device.CreateVideoProcessorOutputView(
            &output_texture,
            &enumerator,
            &raw const output_view_desc,
            Some(&raw mut output_view),
        )?;
        let output_view = output_view.ok_or("D3D11 returned no video output view")?;
        let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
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
        let started = Instant::now();
        let mut changed = u16::from(first.changed);
        for index in 0..frame_count {
            let frame = if index == 0 {
                first.clone()
            } else {
                capture.capture_d3d11()?
            };
            changed = changed.saturating_add(u16::from(index != 0 && frame.changed));
            let mut input_view = None;
            video_device.CreateVideoProcessorInputView(
                &frame.texture,
                &enumerator,
                &raw const input_view_desc,
                Some(&raw mut input_view),
            )?;
            let input_view = input_view.ok_or("D3D11 returned no video input view")?;
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(input_view)),
                ..Default::default()
            };
            video_context.VideoProcessorBlt(
                &processor,
                &output_view,
                u32::from(index),
                &[stream],
            )?;
        }
        let elapsed = started.elapsed();
        Ok(CaptureConversionReport {
            backend: capture.backend_name(),
            width: first.width,
            height: first.height,
            frames: frame_count,
            changed_frames: changed,
            elapsed,
        })
    }
}

#[cfg(target_os = "windows")]
#[allow(
    unsafe_code,
    unsafe_op_in_unsafe_fn,
    clippy::too_many_lines,
    reason = "audited Media Foundation transform experiment kept cohesive for diagnosis"
)]
unsafe fn windows_benchmark_h264(
    width: u16,
    height: u16,
    frame_count: u16,
    bitrate: u32,
) -> Result<(), Box<dyn Error>> {
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::time::Instant;

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11CreateDevice,
    };
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFMediaEventGenerator, IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
        METransformDrainComplete, METransformHaveOutput, METransformNeedInput, MF_MT_AVG_BITRATE,
        MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC_UNLOCK,
        MF_VERSION, MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer,
        MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
        MFVideoInterlace_Progressive, eAVEncH264VProfile_Main,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::core::Interface as _;

    struct MediaFoundation;
    impl Drop for MediaFoundation {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }

    if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
        return Err("hardware H.264 dimensions must be nonzero and even".into());
    }
    if frame_count == 0 || bitrate == 0 {
        return Err("hardware H.264 frame count and bitrate must be nonzero".into());
    }

    MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    let _media_foundation = MediaFoundation;
    let input_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let mut activations: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut activation_count = 0;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&raw const input_info),
        Some(&raw const output_info),
        &raw mut activations,
        &raw mut activation_count,
    )?;
    if activations.is_null() || activation_count == 0 {
        return Err("Windows reported no hardware NV12-to-H.264 encoder".into());
    }
    let slots = std::slice::from_raw_parts_mut(activations, activation_count as usize);
    let activation = slots[0]
        .take()
        .ok_or("hardware encoder activation was empty")?;
    for slot in &mut slots[1..] {
        drop(slot.take());
    }
    CoTaskMemFree(Some(activations.cast::<c_void>()));
    let transform: IMFTransform = activation.ActivateObject()?;
    let attributes = transform.GetAttributes()?;
    let async_unlock = MF_TRANSFORM_ASYNC_UNLOCK;
    attributes.SetUINT32(&raw const async_unlock, 1)?;
    let mut device = None;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&raw mut device),
        None,
        None,
    )?;
    let device = device.ok_or("D3D11 did not return a hardware-encode device")?;
    let mut reset_token = 0;
    let mut device_manager = None;
    MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut device_manager)?;
    let device_manager = device_manager.ok_or("Media Foundation returned no DXGI manager")?;
    device_manager.ResetDevice(&device, reset_token)?;
    transform.ProcessMessage(
        MFT_MESSAGE_SET_D3D_MANAGER,
        device_manager.as_raw() as usize,
    )?;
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
    let frame_rate = 60_u64 << 32 | 1;
    let pixel_aspect = 1_u64 << 32 | 1;
    let output_type = MFCreateMediaType()?;
    output_type.SetGUID(&raw const major_type_attribute, &raw const video_type)?;
    output_type.SetGUID(&raw const subtype_attribute, &raw const h264_type)?;
    output_type.SetUINT64(&raw const frame_size_attribute, frame_size)?;
    output_type.SetUINT64(&raw const frame_rate_attribute, frame_rate)?;
    output_type.SetUINT64(&raw const pixel_aspect_attribute, pixel_aspect)?;
    output_type.SetUINT32(
        &raw const interlace_attribute,
        MFVideoInterlace_Progressive.0 as u32,
    )?;
    output_type.SetUINT32(&raw const bitrate_attribute, bitrate)?;
    output_type.SetUINT32(
        &raw const profile_attribute,
        eAVEncH264VProfile_Main.0 as u32,
    )?;
    transform.SetOutputType(0, &output_type, 0)?;

    let input_type = MFCreateMediaType()?;
    input_type.SetGUID(&raw const major_type_attribute, &raw const video_type)?;
    input_type.SetGUID(&raw const subtype_attribute, &raw const nv12_type)?;
    input_type.SetUINT64(&raw const frame_size_attribute, frame_size)?;
    input_type.SetUINT64(&raw const frame_rate_attribute, frame_rate)?;
    input_type.SetUINT64(&raw const pixel_aspect_attribute, pixel_aspect)?;
    input_type.SetUINT32(
        &raw const interlace_attribute,
        MFVideoInterlace_Progressive.0 as u32,
    )?;
    transform.SetInputType(0, &input_type, 0)?;

    let output_stream = transform.GetOutputStreamInfo(0)?;
    let event_generator: IMFMediaEventGenerator = transform.cast()?;
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

    let sample_duration = 10_000_000_i64 / 60;
    let mut submitted = 0_u16;
    let mut produced = 0_u16;
    let mut encoded_bytes = 0_u32;
    let mut pending_inputs = 0_u16;
    let mut in_flight = 0_u16;
    let mut drain_sent = false;
    let started = Instant::now();
    loop {
        let event = event_generator.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS::default())?;
        event.GetStatus()?.ok()?;
        let event_type = event.GetType()?;
        if event_type == METransformNeedInput.0 as u32 {
            pending_inputs = pending_inputs.saturating_add(1);
        } else if event_type == METransformHaveOutput.0 as u32 {
            let output_sample =
                if output_stream.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                    let sample = MFCreateSample()?;
                    let buffer = MFCreateMemoryBuffer(output_stream.cbSize.max(1))?;
                    sample.AddBuffer(&buffer)?;
                    Some(sample)
                } else {
                    None
                };
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(output_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0;
            transform.ProcessOutput(0, std::slice::from_mut(&mut output), &raw mut status)?;
            let sample = ManuallyDrop::take(&mut output.pSample)
                .ok_or("hardware encoder produced no sample")?;
            drop(ManuallyDrop::take(&mut output.pEvents));
            let buffer = sample.ConvertToContiguousBuffer()?;
            encoded_bytes = encoded_bytes
                .checked_add(buffer.GetCurrentLength()?)
                .ok_or("hardware benchmark byte count overflow")?;
            produced += 1;
            in_flight = in_flight.saturating_sub(1);
        } else if event_type == METransformDrainComplete.0 as u32 {
            break;
        }
        while pending_inputs > 0 && submitted < frame_count && in_flight < 4 {
            let sample = nv12_surface_sample(&device, width, height, submitted, sample_duration)?;
            transform.ProcessInput(0, &sample, 0)?;
            submitted += 1;
            in_flight += 1;
            pending_inputs -= 1;
        }
        if submitted == frame_count && !drain_sent {
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
            drain_sent = true;
        }
    }
    let elapsed = started.elapsed();
    println!("scenario: deterministic-full-motion");
    println!("codec: media-foundation-d3d11-hardware-h264");
    println!("dimensions: {width}x{height}");
    println!("submitted_frames: {submitted}");
    println!("encoded_frames: {produced}");
    println!(
        "pipeline_fps: {:.2}",
        f64::from(produced) / elapsed.as_secs_f64()
    );
    println!(
        "encoded_mbps: {:.2}",
        f64::from(encoded_bytes) * 8.0 / elapsed.as_secs_f64() / 1_000_000.0
    );
    println!("elapsed_ms: {:.2}", elapsed.as_secs_f64() * 1_000.0);
    Ok(())
}

#[cfg(target_os = "windows")]
#[allow(
    unsafe_code,
    unsafe_op_in_unsafe_fn,
    reason = "audited Media Foundation memory-buffer boundary"
)]
unsafe fn nv12_surface_sample(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    width: u16,
    height: u16,
    frame_index: u16,
    duration: i64,
) -> Result<windows::Win32::Media::MediaFoundation::IMFSample, Box<dyn Error>> {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_VIDEO_ENCODER, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
    use windows::Win32::Media::MediaFoundation::{MFCreateDXGISurfaceBuffer, MFCreateSample};
    use windows::core::Interface as _;

    let pixel_count = usize::from(width) * usize::from(height);
    let byte_count = pixel_count
        .checked_mul(3)
        .and_then(|value| value.checked_div(2))
        .ok_or("NV12 sample size overflow")?;
    let mut bytes = vec![0; byte_count];
    let phase = usize::from(frame_index) * 11;
    for (index, value) in bytes[..pixel_count].iter_mut().enumerate() {
        *value = u8::try_from((index + phase) & 0xff)?;
    }
    for (index, value) in bytes[pixel_count..].iter_mut().enumerate() {
        *value = u8::try_from((index * 3 + phase * 5) & 0xff)?;
    }
    let texture_desc = D3D11_TEXTURE2D_DESC {
        Width: u32::from(width),
        Height: u32::from(height),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_VIDEO_ENCODER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let initial_data = D3D11_SUBRESOURCE_DATA {
        pSysMem: bytes.as_ptr().cast(),
        SysMemPitch: u32::from(width),
        SysMemSlicePitch: u32::try_from(byte_count)?,
    };
    let mut texture = None;
    device.CreateTexture2D(
        &raw const texture_desc,
        Some(&raw const initial_data),
        Some(&raw mut texture),
    )?;
    let texture = texture.ok_or("D3D11 did not create an NV12 encoder surface")?;
    let texture_iid = windows::Win32::Graphics::Direct3D11::ID3D11Texture2D::IID;
    let buffer = MFCreateDXGISurfaceBuffer(&raw const texture_iid, &texture, 0, false)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buffer)?;
    sample.SetSampleTime(i64::from(frame_index) * duration)?;
    sample.SetSampleDuration(duration)?;
    Ok(sample)
}
