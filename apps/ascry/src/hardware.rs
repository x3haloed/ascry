use std::error::Error;

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited Media Foundation enumeration and COM allocation boundary"
    )
)]
pub fn probe_video_encoders() -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    return Err("hardware video encoder probing is currently implemented on Windows".into());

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
