#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

// One specification authority for probing and encoding. Experimental low-latency
// rate control is separate from the RealTime property; benchmark before enabling.
static CFDictionaryRef ascry_encoder_specification(void) {
    const void *keys[] = {
        kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
        kVTVideoEncoderSpecification_EnableLowLatencyRateControl
    };
    const void *values[] = {kCFBooleanTrue, kCFBooleanTrue};
    const char *setting = getenv("ASCRY_MACOS_LOW_LATENCY");
    CFIndex count = setting && strcmp(setting, "1") == 0 ? 2 : 1;
    return CFDictionaryCreate(NULL, keys, values, count,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
}

// Requiring hardware in the encoder specification makes a successful session
// a direct capability check rather than an implicit software fallback.
int ascry_vt_h264_hardware_probe(int32_t width, int32_t height, int32_t *status_out) {
    if (!status_out || width <= 0 || height <= 0) {
        return 0;
    }
    *status_out = -1;
    CFDictionaryRef specification = ascry_encoder_specification();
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

typedef struct {
    VTCompressionSessionRef session;
    pthread_mutex_t mutex;
    pthread_cond_t condition;
    CMSampleBufferRef sample;
    OSStatus callback_status;
    int32_t fps;
    int64_t frame_index;
} AscryVTEncoder;

static void ascry_vt_output(void *refcon, void *frame_refcon, OSStatus status,
                            VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    (void)frame_refcon;
    (void)flags;
    AscryVTEncoder *encoder = refcon;
    pthread_mutex_lock(&encoder->mutex);
    if (encoder->sample) {
        CFRelease(encoder->sample);
    }
    encoder->sample = sample;
    if (sample) {
        CFRetain(sample);
    }
    encoder->callback_status = status;
    pthread_cond_signal(&encoder->condition);
    pthread_mutex_unlock(&encoder->mutex);
}

static OSStatus ascry_vt_set_number(VTCompressionSessionRef session, CFStringRef key,
                                    int32_t value) {
    CFNumberRef number = CFNumberCreate(NULL, kCFNumberSInt32Type, &value);
    if (!number) {
        return -1;
    }
    OSStatus status = VTSessionSetProperty(session, key, number);
    CFRelease(number);
    return status;
}

void *ascry_vt_h264_open(int32_t width, int32_t height, int32_t fps,
                         int32_t bitrate, int32_t *status_out) {
    if (!status_out || width <= 0 || height <= 0 || fps <= 0 || bitrate <= 0 ||
        width % 2 || height % 2) {
        return NULL;
    }
    *status_out = -1;
    AscryVTEncoder *encoder = calloc(1, sizeof(*encoder));
    if (!encoder) {
        return NULL;
    }
    pthread_mutex_init(&encoder->mutex, NULL);
    pthread_cond_init(&encoder->condition, NULL);
    encoder->fps = fps;
    CFDictionaryRef specification = ascry_encoder_specification();
    if (!specification) {
        goto fail;
    }
    OSStatus status = VTCompressionSessionCreate(
        NULL, width, height, kCMVideoCodecType_H264, specification, NULL,
        NULL, ascry_vt_output, encoder, &encoder->session);
    CFRelease(specification);
    if (status != noErr || !encoder->session) {
        *status_out = status;
        goto fail;
    }
    status = VTSessionSetProperty(encoder->session, kVTCompressionPropertyKey_RealTime,
                                  kCFBooleanTrue);
    if (status == noErr) {
        status = VTSessionSetProperty(encoder->session,
                                      kVTCompressionPropertyKey_AllowFrameReordering,
                                      kCFBooleanFalse);
    }
    if (status == noErr) {
        status = VTSessionSetProperty(encoder->session,
                                      kVTCompressionPropertyKey_ProfileLevel,
                                      kVTProfileLevel_H264_Baseline_AutoLevel);
    }
    if (status == noErr) {
        status = ascry_vt_set_number(encoder->session,
                                      kVTCompressionPropertyKey_AverageBitRate, bitrate);
    }
    if (status == noErr) {
        status = ascry_vt_set_number(encoder->session,
                                      kVTCompressionPropertyKey_ExpectedFrameRate, fps);
    }
    if (status == noErr) {
        status = ascry_vt_set_number(encoder->session,
                                      kVTCompressionPropertyKey_MaxKeyFrameInterval, fps);
    }
    if (status == noErr) {
        status = VTCompressionSessionPrepareToEncodeFrames(encoder->session);
    }
    *status_out = status;
    if (status != noErr) {
        goto fail;
    }
    return encoder;

fail:
    if (encoder->session) {
        VTCompressionSessionInvalidate(encoder->session);
        CFRelease(encoder->session);
    }
    pthread_cond_destroy(&encoder->condition);
    pthread_mutex_destroy(&encoder->mutex);
    free(encoder);
    return NULL;
}

int ascry_vt_h264_set_bitrate(void *handle, int32_t bitrate) {
    if (!handle || bitrate <= 0) {
        return -1;
    }
    AscryVTEncoder *encoder = handle;
    return ascry_vt_set_number(encoder->session,
                                kVTCompressionPropertyKey_AverageBitRate, bitrate);
}

static int ascry_vt_annex_b(CMSampleBufferRef sample, uint8_t **out_bytes,
                             size_t *out_length) {
    if (!sample || !CMSampleBufferDataIsReady(sample)) {
        return 0;
    }
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    int length_size = 0;
    size_t parameter_count = 0;
    if (!format || CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                       format, 0, NULL, NULL, &parameter_count, &length_size) != noErr ||
        length_size < 1 || length_size > 4) {
        return 0;
    }
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, false);
    bool keyframe = !attachments || CFArrayGetCount(attachments) == 0 ||
                    !CFDictionaryContainsKey(CFArrayGetValueAtIndex(attachments, 0),
                                             kCMSampleAttachmentKey_NotSync);
    size_t parameter_bytes = 0;
    if (keyframe) {
        for (size_t index = 0; index < parameter_count; index++) {
            size_t length = 0;
            if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, index, NULL, &length, NULL, NULL) != noErr ||
                parameter_bytes > SIZE_MAX - 4 ||
                length > SIZE_MAX - parameter_bytes - 4) {
                return 0;
            }
            parameter_bytes += length + 4;
        }
    }
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
    if (!block) {
        return 0;
    }
    size_t raw_length = CMBlockBufferGetDataLength(block);
    uint8_t *raw = malloc(raw_length);
    if (!raw || CMBlockBufferCopyDataBytes(block, 0, raw_length, raw) != noErr) {
        free(raw);
        return 0;
    }
    size_t offset = 0, final_length = parameter_bytes;
    while (offset < raw_length) {
        if (raw_length - offset < (size_t)length_size) {
            free(raw);
            return 0;
        }
        uint32_t nal_length = 0;
        for (int index = 0; index < length_size; index++) {
            nal_length = (nal_length << 8) | raw[offset++];
        }
        if (!nal_length || nal_length > raw_length - offset ||
            final_length > SIZE_MAX - 4 ||
            nal_length > SIZE_MAX - final_length - 4) {
            free(raw);
            return 0;
        }
        final_length += 4 + nal_length;
        offset += nal_length;
    }
    uint8_t *result = malloc(final_length);
    if (!result) {
        free(raw);
        return 0;
    }
    size_t written = 0;
    const uint8_t start_code[] = {0, 0, 0, 1};
    if (keyframe) {
        for (size_t index = 0; index < parameter_count; index++) {
            const uint8_t *parameter = NULL;
            size_t length = 0;
            if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, index, &parameter, &length, NULL, NULL) != noErr || !parameter) {
                free(raw);
                free(result);
                return 0;
            }
            memcpy(result + written, start_code, 4);
            written += 4;
            memcpy(result + written, parameter, length);
            written += length;
        }
    }
    offset = 0;
    while (offset < raw_length) {
        uint32_t nal_length = 0;
        for (int index = 0; index < length_size; index++) {
            nal_length = (nal_length << 8) | raw[offset++];
        }
        memcpy(result + written, start_code, 4);
        written += 4;
        memcpy(result + written, raw + offset, nal_length);
        written += nal_length;
        offset += nal_length;
    }
    free(raw);
    *out_bytes = result;
    *out_length = written;
    return 1;
}

int ascry_vt_h264_encode(void *handle, void *pixel_buffer, uint8_t **out_bytes,
                          size_t *out_length, int32_t *status_out) {
    if (!handle || !pixel_buffer || !out_bytes || !out_length || !status_out) {
        return 0;
    }
    AscryVTEncoder *encoder = handle;
    *out_bytes = NULL;
    *out_length = 0;
    *status_out = -1;
    pthread_mutex_lock(&encoder->mutex);
    if (encoder->sample) {
        CFRelease(encoder->sample);
        encoder->sample = NULL;
    }
    encoder->callback_status = noErr;
    pthread_mutex_unlock(&encoder->mutex);
    CMTime timestamp = CMTimeMake(encoder->frame_index++, encoder->fps);
    OSStatus status = VTCompressionSessionEncodeFrame(
        encoder->session, (CVPixelBufferRef)pixel_buffer, timestamp,
        CMTimeMake(1, encoder->fps), NULL, NULL, NULL);
    if (status == noErr) {
        status = VTCompressionSessionCompleteFrames(encoder->session, timestamp);
    }
    if (status != noErr) {
        *status_out = status;
        return 0;
    }
    pthread_mutex_lock(&encoder->mutex);
    if (!encoder->sample && encoder->callback_status == noErr) {
        struct timespec deadline;
        clock_gettime(CLOCK_REALTIME, &deadline);
        deadline.tv_sec += 2;
        while (!encoder->sample && encoder->callback_status == noErr &&
               pthread_cond_timedwait(&encoder->condition, &encoder->mutex,
                                      &deadline) == 0) {
        }
    }
    CMSampleBufferRef sample = encoder->sample;
    encoder->sample = NULL;
    status = encoder->callback_status;
    pthread_mutex_unlock(&encoder->mutex);
    if (status != noErr || !sample) {
        *status_out = status == noErr ? -1 : status;
        return 0;
    }
    int converted = ascry_vt_annex_b(sample, out_bytes, out_length);
    CFRelease(sample);
    if (!converted) {
        return 0;
    }
    *status_out = noErr;
    return 1;
}

void ascry_vt_h264_free(uint8_t *bytes) {
    free(bytes);
}

void ascry_vt_h264_close(void *handle) {
    if (!handle) {
        return;
    }
    AscryVTEncoder *encoder = handle;
    VTCompressionSessionCompleteFrames(encoder->session, kCMTimeInvalid);
    VTCompressionSessionInvalidate(encoder->session);
    CFRelease(encoder->session);
    if (encoder->sample) {
        CFRelease(encoder->sample);
    }
    pthread_cond_destroy(&encoder->condition);
    pthread_mutex_destroy(&encoder->mutex);
    free(encoder);
}
