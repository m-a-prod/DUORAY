#import <AppKit/AppKit.h>

// Keep the drag area out of the server list, search fields and toolbar buttons.
// A native view receives the original mouse-down event, including its click count.
@interface DuorayDragArea : NSView
@property(nonatomic) CGFloat sidebarWidth;
@end

@implementation DuorayDragArea
- (NSView *)hitTest:(NSPoint)point {
    // Outside the sidebar only the empty top margin is draggable. Keep
    // the rightmost strip available to the page's vertical scroll bar.
    CGFloat y = self.superview.isFlipped ? point.y : NSHeight(self.superview.bounds) - point.y;
    if (point.x > self.sidebarWidth && (y >= 12 || point.x > NSWidth(self.bounds) - 16)) return nil;
    return [super hitTest:point];
}
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (void)mouseDown:(NSEvent *)event {
    if (event.clickCount == 2) {
        [self.window performZoom:nil];
    } else {
        [self.window performWindowDragWithEvent:event];
    }
}
@end

@interface DuorayToolbar : NSToolbar
@property(nonatomic, strong) NSView *sidebar;
@property(nonatomic, strong) DuorayDragArea *dragArea;
@end

@implementation DuorayToolbar
@end

bool duoray_has_glass(void) {
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) return true;
#endif
    return false;
}

bool duoray_style_window(void *rawView, double width, double inset, double title, uint32_t bg) {
    NSView *view = (__bridge NSView *)rawView;
    NSWindow *window = view.window;
    if (!window || view != window.contentView) return false;

    DuorayToolbar *toolbar = (DuorayToolbar *)window.toolbar;
    if (![toolbar isKindOfClass:DuorayToolbar.class]) {
        toolbar = [[DuorayToolbar alloc] initWithIdentifier:@"DUORAY"];
        if (@available(macOS 11.0, *)) {
            window.toolbarStyle = NSWindowToolbarStyleUnified;
            window.titlebarSeparatorStyle = NSTitlebarSeparatorStyleNone;
        }
        window.toolbar = toolbar;
        toolbar.dragArea = [DuorayDragArea new];
        toolbar.dragArea.autoresizingMask = NSViewWidthSizable | (view.isFlipped ? NSViewMaxYMargin : NSViewMinYMargin);
        [view addSubview:toolbar.dragArea];
    }
    const CGFloat height = NSHeight(view.bounds);
    toolbar.dragArea.sidebarWidth = width;
    toolbar.dragArea.frame = NSMakeRect(0, view.isFlipped ? 0 : height - title, NSWidth(view.bounds), title);

    window.backgroundColor = [NSColor colorWithSRGBRed:((bg >> 16) & 255) / 255.
                                                 green:((bg >> 8) & 255) / 255.
                                                  blue:(bg & 255) / 255. alpha:1];
    if (inset == 0) {
        [toolbar.sidebar removeFromSuperview];
        toolbar.sidebar = nil;
        return true;
    }

#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) {
        if (!view.superview) return false;

        // Leave winit's contentView and OpenGL layer intact. Only the background
        // belongs below it. The sidebar's text, lists and buttons stay in Slint.
        if (!toolbar.sidebar) {
            NSGlassEffectView *material = [NSGlassEffectView new];
            material.cornerRadius = 18;
            material.autoresizingMask = NSViewHeightSizable;
            toolbar.sidebar = material;
        }
        if (toolbar.sidebar.superview != view.superview) {
            [view.superview addSubview:toolbar.sidebar positioned:NSWindowBelow relativeTo:view];
        }
        toolbar.sidebar.frame = NSMakeRect(inset, inset, MAX(0, width - inset), MAX(0, height - 2 * inset));
        return true;
    }
#endif
    return false;
}
