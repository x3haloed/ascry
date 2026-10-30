#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

#include <stdint.h>
#include <stdio.h>
#include <string.h>

// Keep the framework weakly linked for the Core Graphics fallback on macOS 12.0–12.2.
API_AVAILABLE(macos(12.3))
@interface AscryScreenStream : NSObject <SCStreamOutput, SCStreamDelegate>
@property(nonatomic, strong) SCStream *stream;
@property(nonatomic, strong) SCStreamConfiguration *configuration;
@property(nonatomic, strong) NSCondition *condition;
@property(nonatomic, assign) CVPixelBufferRef latest;
@property(nonatomic, assign) BOOL stopped;
@property(nonatomic, assign) uint64_t generation;
@end

@implementation AscryScreenStream
- (instancetype)init {
    self = [super init];
    if (self) {
        _condition = [NSCondition new];
    }
    return self;
}

- (void)dealloc {
    if (_latest) {
        CVPixelBufferRelease(_latest);
    }
}

- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
                   ofType:(SCStreamOutputType)type {
    (void)stream;
    if (type != SCStreamOutputTypeScreen) {
        return;
    }
    // macOS-specific freshness: idle callbacks are not new screen images.
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (!attachments || CFArrayGetCount(attachments) == 0) {
        return;
    }
    NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(attachments, 0);
    NSNumber *status = info[SCStreamFrameInfoStatus];
    if (!status || status.integerValue != SCFrameStatusComplete) {
        return;
    }
    CVPixelBufferRef pixel = CMSampleBufferGetImageBuffer(sampleBuffer);
    if (!pixel) {
        return;
    }
    CVPixelBufferRetain(pixel);
    [self.condition lock];
    CVPixelBufferRef previous = self.latest;
    self.latest = pixel;
    self.generation += 1;
    [self.condition signal];
    [self.condition unlock];
    if (previous) {
        CVPixelBufferRelease(previous);
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    [self.condition lock];
    self.stopped = YES;
    [self.condition broadcast];
    [self.condition unlock];
}
@end

static void ascry_error(char *buffer, size_t length, NSString *message) {
    if (buffer && length) {
        snprintf(buffer, length, "%s", message.UTF8String ?: "ScreenCaptureKit failed");
    }
}

int ascry_sck_supported(void) {
    if (@available(macOS 12.3, *)) {
        return NSClassFromString(@"SCStream") != Nil;
    }
    return 0;
}

void *ascry_sck_open(uint32_t display_id, char *error_text, size_t error_length) {
    if (!ascry_sck_supported()) {
        ascry_error(error_text, error_length, @"ScreenCaptureKit is unavailable");
        return NULL;
    }
    if (@available(macOS 12.3, *)) {
        dispatch_semaphore_t content_ready = dispatch_semaphore_create(0);
        __block SCShareableContent *content = nil;
        __block NSError *content_error = nil;
        [SCShareableContent getShareableContentWithCompletionHandler:
            ^(SCShareableContent *value, NSError *error) {
                content = value;
                content_error = error;
                dispatch_semaphore_signal(content_ready);
            }];
        if (dispatch_semaphore_wait(content_ready,
                                    dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC))) {
            ascry_error(error_text, error_length, @"ScreenCaptureKit discovery timed out");
            return NULL;
        }
        if (!content) {
            ascry_error(error_text, error_length,
                        content_error.localizedDescription ?: @"ScreenCaptureKit discovery failed");
            return NULL;
        }

        SCDisplay *display = nil;
        for (SCDisplay *candidate in content.displays) {
            if (candidate.displayID == display_id) {
                display = candidate;
                break;
            }
        }
        if (!display) {
            ascry_error(error_text, error_length, @"the main display is unavailable");
            return NULL;
        }

        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(display_id);
        if (!mode) {
            ascry_error(error_text, error_length, @"the main display has no video mode");
            return NULL;
        }
        size_t width = CGDisplayModeGetPixelWidth(mode);
        size_t height = CGDisplayModeGetPixelHeight(mode);
        CGDisplayModeRelease(mode);

        SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display
                                                         excludingWindows:@[]];
        SCStreamConfiguration *config = [SCStreamConfiguration new];
        config.width = width;
        config.height = height;
        config.pixelFormat = kCVPixelFormatType_32BGRA;
        config.minimumFrameInterval = CMTimeMake(1, 60);
        config.queueDepth = 3;
        config.colorSpaceName = kCGColorSpaceSRGB;

        AscryScreenStream *capture = [AscryScreenStream new];
        capture.configuration = config;
        capture.stream = [[SCStream alloc] initWithFilter:filter
                                           configuration:config
                                                delegate:capture];
        NSError *add_error = nil;
        dispatch_queue_t queue = dispatch_queue_create("dev.ascry.screen-capture", DISPATCH_QUEUE_SERIAL);
        if (![capture.stream addStreamOutput:capture
                                       type:SCStreamOutputTypeScreen
                         sampleHandlerQueue:queue
                                      error:&add_error]) {
            ascry_error(error_text, error_length,
                        add_error.localizedDescription ?: @"could not add screen output");
            return NULL;
        }

        dispatch_semaphore_t started = dispatch_semaphore_create(0);
        __block NSError *start_error = nil;
        [capture.stream startCaptureWithCompletionHandler:^(NSError *error) {
            start_error = error;
            dispatch_semaphore_signal(started);
        }];
        if (dispatch_semaphore_wait(started,
                                    dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC))) {
            ascry_error(error_text, error_length, @"ScreenCaptureKit start timed out");
            void *retained = (void *)CFBridgingRetain(capture);
            [capture.stream stopCaptureWithCompletionHandler:^(NSError *error) {
                (void)error;
                [capture.stream removeStreamOutput:capture type:SCStreamOutputTypeScreen error:nil];
                capture.stream = nil;
                (void)CFBridgingRelease(retained);
            }];
            return NULL;
        }
        if (start_error) {
            ascry_error(error_text, error_length, start_error.localizedDescription);
            [capture.stream removeStreamOutput:capture type:SCStreamOutputTypeScreen error:nil];
            capture.stream = nil;
            return NULL;
        }
        return (void *)CFBridgingRetain(capture);
    }
    return NULL;
}

// Returns 0 for a copied frame, 1 when the destination is too small, and -1 on
// capture failure. A caller can retry with the reported dimensions after 1.
int ascry_sck_copy(void *handle, uint8_t *rgb, size_t capacity,
                   uint32_t *out_width, uint32_t *out_height) {
    if (!handle || !rgb || !out_width || !out_height) {
        return -1;
    }
    if (@available(macOS 12.3, *)) {
        AscryScreenStream *capture = (__bridge AscryScreenStream *)handle;
        [capture.condition lock];
        while (!capture.latest && !capture.stopped) {
            if (![capture.condition waitUntilDate:[NSDate dateWithTimeIntervalSinceNow:5]]) {
                [capture.condition unlock];
                return -1;
            }
        }
        if (capture.stopped) {
            [capture.condition unlock];
            return -1;
        }
        CVPixelBufferRef pixel = capture.latest;
        CVPixelBufferRetain(pixel);
        [capture.condition unlock];

        size_t width = CVPixelBufferGetWidth(pixel);
        size_t height = CVPixelBufferGetHeight(pixel);
        *out_width = (uint32_t)width;
        *out_height = (uint32_t)height;
        if (!width || !height || width > UINT16_MAX || height > UINT16_MAX ||
            width > SIZE_MAX / height / 3 ||
            CVPixelBufferGetPixelFormatType(pixel) != kCVPixelFormatType_32BGRA) {
            CVPixelBufferRelease(pixel);
            return -1;
        }
        if (capacity < width * height * 3) {
            CVPixelBufferRelease(pixel);
            return 1;
        }
        if (CVPixelBufferLockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            CVPixelBufferRelease(pixel);
            return -1;
        }
        const uint8_t *base = CVPixelBufferGetBaseAddress(pixel);
        size_t stride = CVPixelBufferGetBytesPerRow(pixel);
        if (!base || stride < width * 4) {
            CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
            CVPixelBufferRelease(pixel);
            return -1;
        }
        for (size_t y = 0; y < height; y++) {
            const uint8_t *source = base + y * stride;
            uint8_t *target = rgb + y * width * 3;
            for (size_t x = 0; x < width; x++) {
                target[x * 3] = source[x * 4 + 2];
                target[x * 3 + 1] = source[x * 4 + 1];
                target[x * 3 + 2] = source[x * 4];
            }
        }
        CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
        CVPixelBufferRelease(pixel);
        return 0;
    }
    return -1;
}

// Transfers one retained native pixel buffer to the caller. It remains valid
// after the stream advances and must be released with ascry_sck_release_pixel.
int ascry_sck_retain_pixel(void *handle, void **out_pixel,
                           uint32_t *out_width, uint32_t *out_height, uint64_t *out_generation) {
    if (!handle || !out_pixel || !out_width || !out_height || !out_generation) {
        return 0;
    }
    if (@available(macOS 12.3, *)) {
        AscryScreenStream *capture = (__bridge AscryScreenStream *)handle;
        [capture.condition lock];
        while (!capture.latest && !capture.stopped) {
            if (![capture.condition waitUntilDate:[NSDate dateWithTimeIntervalSinceNow:5]]) {
                [capture.condition unlock];
                return 0;
            }
        }
        if (capture.stopped) {
            [capture.condition unlock];
            return 0;
        }
        CVPixelBufferRef pixel = capture.latest;
        CVPixelBufferRetain(pixel);
        uint64_t generation = capture.generation;
        [capture.condition unlock];
        size_t width = CVPixelBufferGetWidth(pixel);
        size_t height = CVPixelBufferGetHeight(pixel);
        if (!width || !height || width > UINT16_MAX || height > UINT16_MAX ||
            CVPixelBufferGetPixelFormatType(pixel) != kCVPixelFormatType_32BGRA) {
            CVPixelBufferRelease(pixel);
            return 0;
        }
        *out_generation = generation;
        *out_pixel = pixel;
        *out_width = (uint32_t)width;
        *out_height = (uint32_t)height;
        return 1;
    }
    return 0;
}

// The video worker owns configuration updates; input delivery never waits here.
int ascry_sck_set_active(void *handle, int active) {
    if (!handle) return 0;
    if (@available(macOS 12.3, *)) {
        AscryScreenStream *capture = (__bridge AscryScreenStream *)handle;
        capture.configuration.minimumFrameInterval = CMTimeMake(1, active ? 60 : 1);
        dispatch_semaphore_t updated = dispatch_semaphore_create(0);
        __block NSError *failure = nil;
        [capture.stream updateConfiguration:capture.configuration completionHandler:^(NSError *error) {
            failure = error;
            dispatch_semaphore_signal(updated);
        }];
        if (dispatch_semaphore_wait(updated, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC))) return 0;
        return failure == nil;
    }
    return 0;
}

// Waiting releases the capture lock. Native input is serviced by a separate worker.
int ascry_sck_wait_change(void *handle, uint64_t generation, uint32_t timeout_ms) {
    if (!handle) return 0;
    if (@available(macOS 12.3, *)) {
        AscryScreenStream *capture = (__bridge AscryScreenStream *)handle;
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:(double)timeout_ms / 1000.0];
        [capture.condition lock];
        while (!capture.stopped && capture.generation == generation) {
            if (![capture.condition waitUntilDate:deadline]) break;
        }
        int running = !capture.stopped;
        [capture.condition unlock];
        return running;
    }
    return 0;
}

void ascry_sck_release_pixel(void *pixel) {
    if (pixel) {
        CVPixelBufferRelease((CVPixelBufferRef)pixel);
    }
}

void ascry_sck_close(void *handle) {
    if (!handle) {
        return;
    }
    if (@available(macOS 12.3, *)) {
        AscryScreenStream *capture = (__bridge AscryScreenStream *)handle;
        dispatch_semaphore_t stopped = dispatch_semaphore_create(0);
        [capture.stream stopCaptureWithCompletionHandler:^(NSError *error) {
            (void)error;
            [capture.stream removeStreamOutput:capture type:SCStreamOutputTypeScreen error:nil];
            capture.stream = nil;
            (void)CFBridgingRelease(handle);
            dispatch_semaphore_signal(stopped);
        }];
        // The completion handler owns the handle if native shutdown is slow.
        dispatch_semaphore_wait(stopped,
                                dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC));
    }
}
