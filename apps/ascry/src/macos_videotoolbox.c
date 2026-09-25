#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdint.h>

// Requiring hardware in the encoder specification makes a successful session
// a direct capability check rather than an implicit software fallback.
int ascry_vt_h264_hardware_probe(int32_t width, int32_t height, int32_t *status_out) {
    if (!status_out || width <= 0 || height <= 0) {
        return 0;
    }
    *status_out = -1;
    const void *keys[] = {kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder};
    const void *values[] = {kCFBooleanTrue};
    CFDictionaryRef specification = CFDictionaryCreate(
        NULL, keys, values, 1, &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks);
    if (!specification) {
        return 0;
    }
    VTCompressionSessionRef session = NULL;
    OSStatus status = VTCompressionSessionCreate(
        NULL, width, height, kCMVideoCodecType_H264, specification, NULL,
        NULL, NULL, NULL, &session);
    CFRelease(specification);
    *status_out = status;
    if (status != noErr || !session) {
        return 0;
    }
    VTCompressionSessionInvalidate(session);
    CFRelease(session);
    return 1;
}
