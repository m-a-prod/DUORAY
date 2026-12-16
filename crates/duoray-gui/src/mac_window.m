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
@property(nonatomic, strong) DuorayDragArea *dragArea;
@end

@implementation DuorayToolbar
@end

void duoray_style_window(void *rawView, double width, double title) {
    NSView *view = (__bridge NSView *)rawView;
    NSWindow *window = view.window;
    if (!window || view != window.contentView) return;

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
    // AppKit draws even an empty unified toolbar over full-screen content.
    // Hide it together with the drag area until the traffic lights return.
    toolbar.visible = title > 0;
    const CGFloat height = NSHeight(view.bounds);
    toolbar.dragArea.sidebarWidth = width;
    toolbar.dragArea.frame = NSMakeRect(0, view.isFlipped ? 0 : height - title, NSWidth(view.bounds), title);
}
