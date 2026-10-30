#import <Cocoa/Cocoa.h>
#import <MetalKit/MetalKit.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdatomic.h>

// The main run loop owns one process-lifetime source, with no retained window.
// A version-0 source coalesces network notifications without making input events.
static _Atomic(CFRunLoopSourceRef) ascry_wake_source = NULL;
static atomic_uint_fast64_t ascry_wake_sequence = 0;
static void ascry_wake_perform(void *info) { (void)info; }
static void ascry_prepare_wake_source(void) {
    if (atomic_load_explicit(&ascry_wake_source, memory_order_acquire)) return;
    CFRunLoopSourceContext context = {0};
    context.perform = ascry_wake_perform;
    CFRunLoopSourceRef source = CFRunLoopSourceCreate(NULL, 0, &context);
    if (!source) return;
    CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopDefaultMode);
    atomic_store_explicit(&ascry_wake_source, source, memory_order_release);
    CFRelease(source); // The main run loop retains it until application teardown.
}

// A local monitor sees the complete event sequence, including Command key-up
// and short clicks that disappear from a polled mouse-button snapshot.
typedef struct { uint32_t kind, code, pressed, flags; double x, y; } AscryEvent;
typedef struct {
    NSWindow *window;
    id monitor, resigned;
    AscryEvent events[1024];
    unsigned head, count;
} AscryInput;

static void enqueue(AscryInput *input, AscryEvent event) {
    if (input->count == 1024) {
        // Never preserve half a gesture after overload.
        input->head = 0; input->count = 1;
        input->events[0] = (AscryEvent){ .kind = 5 };
        return;
    }
    input->events[(input->head + input->count++) % 1024] = event;
}

void *ascry_input_open(void *window) {
    AscryInput *input = calloc(1, sizeof(AscryInput));
    if (!input) return NULL;
    input->window = [(NSWindow *)window retain];
    input->resigned = [[NSNotificationCenter defaultCenter]
        addObserverForName:NSWindowDidResignKeyNotification object:input->window
        queue:nil usingBlock:^(NSNotification *note) {
            (void)note;
            enqueue(input, (AscryEvent){ .kind = 5 });
        }];
    NSEventMask mask = NSEventMaskKeyDown | NSEventMaskKeyUp | NSEventMaskFlagsChanged |
        NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp |
        NSEventMaskRightMouseDown | NSEventMaskRightMouseUp |
        NSEventMaskOtherMouseDown | NSEventMaskOtherMouseUp |
        NSEventMaskMouseMoved | NSEventMaskLeftMouseDragged |
        NSEventMaskRightMouseDragged | NSEventMaskOtherMouseDragged | NSEventMaskScrollWheel;
    input->monitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *event) {
        if (event.window != input->window || !input->window.isKeyWindow) return event;
        AscryEvent next = { .flags = (uint32_t)event.modifierFlags };
        switch (event.type) {
            case NSEventTypeKeyDown: case NSEventTypeKeyUp:
                next.kind = 1; next.code = event.keyCode;
                next.pressed = event.type == NSEventTypeKeyDown;
                enqueue(input, next);
                // Handle viewer keys here; don't let menu equivalents consume a
                // remote shortcut or suppress its corresponding key-up.
                return nil;
            case NSEventTypeFlagsChanged:
                next.kind = 6; enqueue(input, next); return nil;
            case NSEventTypeLeftMouseDown: case NSEventTypeLeftMouseUp:
            case NSEventTypeRightMouseDown: case NSEventTypeRightMouseUp:
            case NSEventTypeOtherMouseDown: case NSEventTypeOtherMouseUp:
                next.kind = 2; next.code = (uint32_t)event.buttonNumber;
                next.pressed = event.type == NSEventTypeLeftMouseDown ||
                    event.type == NSEventTypeRightMouseDown || event.type == NSEventTypeOtherMouseDown;
                break;
            case NSEventTypeScrollWheel:
                next.kind = 4; next.x = event.scrollingDeltaX; next.y = event.scrollingDeltaY;
                if (event.hasPreciseScrollingDeltas) { next.x /= 10; next.y /= 10; }
                enqueue(input, next); return event;
            default: next.kind = 3; break;
        }
        // minifb's child render view extends beneath its custom title bar.
        // NSEvent already uses window content coordinates; converting through
        // that child view adds a title-bar offset to every remote click.
        NSPoint point = event.locationInWindow;
        NSRect content = [NSWindow contentRectForFrameRect:input->window.frame
            styleMask:input->window.styleMask];
        next.x = point.x / MAX(1, content.size.width);
        next.y = (content.size.height - point.y) / MAX(1, content.size.height);
        enqueue(input, next);
        return event;
    }];
    return input;
}

int ascry_input_poll(void *handle, AscryEvent *event) {
    AscryInput *input = handle;
    if (!input->count) return 0;
    *event = input->events[input->head];
    input->head = (input->head + 1) % 1024; input->count--;
    return 1;
}

void ascry_input_close(void *handle) {
    AscryInput *input = handle;
    [NSEvent removeMonitor:input->monitor];
    [[NSNotificationCenter defaultCenter] removeObserver:input->resigned];
    [input->window release];
    free(input);
}

void ascry_launch_viewer(const char *bundle_path, const char *profile_path) {
    NSWorkspaceOpenConfiguration *configuration = [NSWorkspaceOpenConfiguration configuration];
    configuration.createsNewApplicationInstance = YES;
    configuration.activates = YES;
    configuration.arguments = @[@"connect", [NSString stringWithUTF8String:profile_path]];
    NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:bundle_path]];
    [[NSWorkspace sharedWorkspace] openApplicationAtURL:url configuration:configuration
        completionHandler:^(NSRunningApplication *app, NSError *error) {
            (void)app;
            if (error) NSLog(@"Ascry could not open viewer: %@", error);
        }];
}

// macOS-only on-demand drawing: minifb otherwise redraws continuously.
// No native object is retained here; the caller owns the NSWindow on this thread.
static MTKView *ascry_metal_view(NSView *view) {
    if ([view isKindOfClass:[MTKView class]]) return (MTKView *)view;
    for (NSView *child in view.subviews) {
        MTKView *found = ascry_metal_view(child);
        if (found) return found;
    }
    return nil;
}

int ascry_render_on_demand(void *window, int redraw) {
    if (![NSThread isMainThread] || !window) return 0;
    MTKView *view = ascry_metal_view([(NSWindow *)window contentView]);
    if (!view) return 0;
    if (!view.paused) view.paused = YES;
    if (!view.enableSetNeedsDisplay) view.enableSetNeedsDisplay = YES;
    if (redraw) [view setNeedsDisplay:YES];
    return 1;
}

int ascry_viewer_visible(void *window) {
    NSWindow *view = (NSWindow *)window;
    return view && view.isVisible && !view.isMiniaturized && !NSApp.isHidden;
}

void ascry_viewer_prepare(void *window) {
    NSWindow *view = (NSWindow *)window;
    if (view && [NSThread isMainThread]) {
        ascry_prepare_wake_source();
        view.styleMask |= NSWindowStyleMaskMiniaturizable;
    }
}
int ascry_viewer_set_minimized(void *window, int minimized) {
    NSWindow *view = (NSWindow *)window;
    if (!view || ![NSThread isMainThread]) return -1;
    if (minimized) [view miniaturize:nil];
    else [view deminiaturize:nil];
    return view.isMiniaturized ? 1 : 0;
}

int ascry_viewer_is_minimized(void *window) {
    return window && [(NSWindow *)window isMiniaturized];
}

uint64_t ascry_viewer_wake_generation(void) {
    return atomic_load_explicit(&ascry_wake_sequence, memory_order_acquire);
}
void ascry_viewer_wake(void) {
    atomic_fetch_add_explicit(&ascry_wake_sequence, 1, memory_order_release);
    CFRunLoopSourceRef source = atomic_load_explicit(&ascry_wake_source, memory_order_acquire);
    if (source) {
        CFRunLoopSourceSignal(source);
        CFRunLoopWakeUp(CFRunLoopGetMain());
    }
}
void ascry_viewer_wait(uint32_t timeout_ms, uint64_t observed_generation) {
    if (![NSThread isMainThread] || !NSApp) return;
    @autoreleasepool {
        // Preserve queued input for minifb's ordinary event monitor and dispatcher.
        if ([NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate distantPast]
            inMode:NSDefaultRunLoopMode dequeue:NO]) return;
        // AppKit may service our source while peeking at native events. Preserve
        // its notification across that peek and the preceding channel read.
        if (ascry_viewer_wake_generation() != observed_generation) return;
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, (double)timeout_ms / 1000.0, true);
    }
}
