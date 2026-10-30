#import <Cocoa/Cocoa.h>
#include <stdint.h>
#include <stdlib.h>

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
