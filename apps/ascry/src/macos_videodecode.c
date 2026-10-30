// macOS-only verified hardware decoding. Packed pixel presentation still copies.
#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    VTDecompressionSessionRef session;
    CMVideoFormatDescriptionRef format;
    CVPixelBufferRef image;
    OSStatus status;
} AscryVTDecoder;

static void decoded(void *context, void *source, OSStatus status,
                    VTDecodeInfoFlags flags, CVImageBufferRef image,
                    CMTime timestamp, CMTime duration) {
    (void)source; (void)flags; (void)timestamp; (void)duration;
    AscryVTDecoder *decoder = context;
    decoder->status = status;
    if (image) {
        if (decoder->image) CVPixelBufferRelease(decoder->image);
        decoder->image = CVPixelBufferRetain(image);
    }
}

void ascry_vtd_close(void *handle) {
    AscryVTDecoder *decoder = handle;
    if (!decoder) return;
    if (decoder->session) {
        VTDecompressionSessionWaitForAsynchronousFrames(decoder->session);
        VTDecompressionSessionInvalidate(decoder->session);
        CFRelease(decoder->session);
    }
    if (decoder->format) CFRelease(decoder->format);
    if (decoder->image) CVPixelBufferRelease(decoder->image);
    free(decoder);
}

void *ascry_vtd_open(const uint8_t *sps, size_t sps_len,
                     const uint8_t *pps, size_t pps_len, int32_t *status) {
    if (!sps || !pps || !sps_len || !pps_len || !status) return NULL;
    AscryVTDecoder *decoder = calloc(1, sizeof(*decoder));
    if (!decoder) { *status = -1; return NULL; }
    const uint8_t *sets[] = {sps, pps};
    size_t lengths[] = {sps_len, pps_len};
    *status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        NULL, 2, sets, lengths, 4, &decoder->format);
    if (*status) { ascry_vtd_close(decoder); return NULL; }
    const void *keys[] = {kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder};
    const void *values[] = {kCFBooleanTrue};
    CFDictionaryRef specification = CFDictionaryCreate(NULL, keys, values, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    int32_t pixel_format = kCVPixelFormatType_32BGRA;
    CFNumberRef number = CFNumberCreate(NULL, kCFNumberSInt32Type, &pixel_format);
    if (!number) {
        if (specification) CFRelease(specification);
        *status = -1; ascry_vtd_close(decoder); return NULL;
    }
    const void *pixel_keys[] = {kCVPixelBufferPixelFormatTypeKey};
    const void *pixel_values[] = {number};
    CFDictionaryRef attributes = CFDictionaryCreate(NULL, pixel_keys, pixel_values, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    if (!specification || !number || !attributes) {
        if (specification) CFRelease(specification);
        if (attributes) CFRelease(attributes);
        if (number) CFRelease(number);
        *status = -1; ascry_vtd_close(decoder); return NULL;
    }
    VTDecompressionOutputCallbackRecord callback = {decoded, decoder};
    *status = VTDecompressionSessionCreate(NULL, decoder->format, specification,
                                          attributes, &callback, &decoder->session);
    CFRelease(attributes); CFRelease(number); CFRelease(specification);
    if (*status) { ascry_vtd_close(decoder); return NULL; }
    CFTypeRef hardware = NULL;
    *status = VTSessionCopyProperty(decoder->session,
        kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder, NULL, &hardware);
    int verified = !*status && hardware && CFEqual(hardware, kCFBooleanTrue);
    if (hardware) CFRelease(hardware);
    if (!verified) { *status = -1; ascry_vtd_close(decoder); return NULL; }
    VTSessionSetProperty(decoder->session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
    return decoder;
}

int ascry_vtd_matches_dimensions(void *handle, uint32_t width, uint32_t height) {
    AscryVTDecoder *decoder = handle;
    if (!decoder || !decoder->format) return 0;
    CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(decoder->format);
    return size.width > 0 && size.height > 0 &&
           (uint32_t)size.width == width && (uint32_t)size.height == height;
}

int32_t ascry_vtd_decode(void *handle, const uint8_t *bytes, size_t length,
                        uint32_t *rgb, uint32_t width, uint32_t height) {
    AscryVTDecoder *decoder = handle;
    if (!decoder || !bytes || !length || !rgb || !width || !height) return -1;
    if (decoder->image) { CVPixelBufferRelease(decoder->image); decoder->image = NULL; }
    decoder->status = noErr;
    CMBlockBufferRef block = NULL;
    CMSampleBufferRef sample = NULL;
    OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, length, NULL,
        NULL, 0, length, 0, &block);
    if (!status) status = CMBlockBufferReplaceDataBytes(bytes, block, 0, length);
    if (!status) status = CMSampleBufferCreateReady(NULL, block, decoder->format,
        1, 0, NULL, 1, &length, &sample);
    if (!status) status = VTDecompressionSessionDecodeFrame(decoder->session,
        sample, 0, NULL, NULL);
    // Callback storage is owned by the decoder and survives until all work finishes.
    OSStatus waited = VTDecompressionSessionWaitForAsynchronousFrames(decoder->session);
    if (sample) CFRelease(sample);
    if (block) CFRelease(block);
    if (!status) status = waited;
    if (!status) status = decoder->status;
    if (status || !decoder->image) return status ? status : -1;
    CVPixelBufferRef image = decoder->image;
    if (CVPixelBufferGetWidth(image) != width || CVPixelBufferGetHeight(image) != height ||
        CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA) return -1;
    status = CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    if (status) return status;
    const uint8_t *base = CVPixelBufferGetBaseAddress(image);
    size_t stride = CVPixelBufferGetBytesPerRow(image);
    if (!base || stride < (size_t)width * 4) status = -1;
    else for (size_t y = 0; y < height; y++) {
        const uint8_t *source = base + y * stride;
        uint32_t *target = rgb + y * (size_t)width;
        for (size_t x = 0; x < width; x++) {
            target[x] = ((uint32_t)source[x*4+2] << 16) |
                        ((uint32_t)source[x*4+1] << 8) | source[x*4];
        }
    }
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    return status;
}
