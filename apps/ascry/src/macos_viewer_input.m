#import <Cocoa/Cocoa.h>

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
