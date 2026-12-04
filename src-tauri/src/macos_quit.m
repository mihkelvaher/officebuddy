#import <AppKit/AppKit.h>
#import <objc/runtime.h>

static __weak NSWindow *editorWindow;
// AppKit sends Dock Quit and system quit requests directly to the application
// delegate. Route them through the same asynchronous close check as the menu.
static NSApplicationTerminateReply officeBuddyShouldTerminate(id delegate, SEL selector, NSApplication *app) {
    (void)delegate;
    (void)selector;
    (void)app;
    NSWindow *window = editorWindow;
    if (!window) return NSTerminateNow;
    // Let the normal event loop run the webview prompt. AppKit's deferred
    // termination mode can block the IPC needed to save from that prompt.
    dispatch_async(dispatch_get_main_queue(), ^{
        [window makeKeyAndOrderFront:nil];
        [window performClose:nil];
    });
    return NSTerminateCancel;
}

void officebuddy_install_quit_guard(void *windowPtr) {
    editorWindow = (__bridge NSWindow *)windowPtr;
    SEL selector = @selector(applicationShouldTerminate:);
    struct objc_method_description method =
        protocol_getMethodDescription(@protocol(NSApplicationDelegate), selector, NO, YES);
    // Tao's delegate has no implementation of this optional AppKit method.
    // Leave an existing implementation alone if that changes.
    id<NSApplicationDelegate> delegate = NSApp.delegate;
    if (delegate && ![delegate respondsToSelector:selector] && method.types &&
        class_addMethod(object_getClass(delegate), selector, (IMP)officeBuddyShouldTerminate, method.types)) {
        // AppKit caches which optional delegate callbacks are available.
        NSApp.delegate = nil;
        NSApp.delegate = delegate;
    }
}
