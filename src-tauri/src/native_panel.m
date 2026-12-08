#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

typedef struct {
    uint32_t id;
    double right, bottom, height;
    double display_right, pointer_x, pointer_y;
    bool left_down, reduce_motion;
    double active_width;
} RailScreen;

typedef struct {
    uint32_t kind;
    const uint8_t *bytes;
    size_t length;
} RailEntry;

typedef void (*RailEventCallback)(uint32_t);
typedef bool (*RailDropCallback)(const RailEntry *, size_t);

enum { RailTick, RailOutside, RailDragEntered, RailDragExited, RailKeyChanged, RailEdgeClick, RailPointerDrag, RailDragOver, RailEscape };
static const CGFloat RailIdleWidth = 6.0;
static const CGFloat RailContentWidth = 332.0;
const NSUInteger RailMaxImageBytes = 64 * 1024 * 1024;
const NSUInteger RailMaxTextBytes = 1024 * 1024;

@interface EdgeRailPanel : NSPanel <NSWindowDelegate, NSDraggingSource>
@property(nonatomic) BOOL textEditing;
@property(nonatomic) BOOL browserFocused;
@property(nonatomic, weak) NSView *shellView;
@property(nonatomic, weak) WKWebView *activeBrowser;
@property(nonatomic, strong) NSTimer *widthTimer;
@property(nonatomic) RailEventCallback onEvent;
@property(nonatomic) RailDropCallback onDrop;
@property(nonatomic, strong) NSTimer *railTimer;
@property(nonatomic, strong) id localMonitor;
@property(nonatomic, strong) id globalMonitor;
@property(nonatomic, strong) NSView *dropSurface;
@property(nonatomic, strong) NSEvent *mediaDown;
@property(nonatomic, strong) NSEvent *mediaMoved;
@property(nonatomic, strong) NSURL *mediaURL;
@property(nonatomic, strong) NSURL *mediaPoster;
@property(nonatomic) BOOL draggingMedia;
@property(nonatomic) BOOL pullTabHitMode;
@property(nonatomic) NSRect pullTabStripRect;
@property(nonatomic) NSRect pullTabHitRect;
@end

@interface EdgeRailSurface : NSView
@property(nonatomic, weak) EdgeRailPanel *panel;
@end

static NSString *const RailLegacyFiles = @"NSFilenamesPboardType";

static NSArray<NSPasteboardType> *rail_drop_types(void) {
    return @[NSPasteboardTypeFileURL, RailLegacyFiles, NSPasteboardTypePNG, NSPasteboardTypeTIFF,
             NSPasteboardTypeString];
}

static NSDragOperation rail_drag_operation(id<NSDraggingInfo> sender) {
    if ([sender.draggingSource isKindOfClass:EdgeRailPanel.class]) return NSDragOperationNone;
    if (![sender.draggingPasteboard availableTypeFromArray:rail_drop_types()]) return NSDragOperationNone;
    NSDragOperation mask = sender.draggingSourceOperationMask;
    if (mask & NSDragOperationCopy) return NSDragOperationCopy;
    return (mask & NSDragOperationGeneric) ? NSDragOperationGeneric : NSDragOperationNone;
}

static bool rail_submit_drop(EdgeRailPanel *panel, id<NSDraggingInfo> sender) {
    if (!panel.onDrop || rail_drag_operation(sender) == NSDragOperationNone) {
        return false;
    }
    NSPasteboard *pasteboard = sender.draggingPasteboard;
    NSDictionary *fileOptions = @{NSPasteboardURLReadingFileURLsOnlyKey: @YES};
    NSArray<NSURL *> *urls = [pasteboard readObjectsForClasses:@[NSURL.class] options:fileOptions];
    NSMutableArray<NSData *> *payloads = [NSMutableArray array];
    uint32_t kind = 0;
    for (NSURL *url in urls) {
        const char *path = url.fileSystemRepresentation;
        if (path) {
            [payloads addObject:[NSData dataWithBytes:path length:strlen(path)]];
        }
    }

    if (payloads.count == 0) {
        id legacy = [pasteboard propertyListForType:RailLegacyFiles];
        if ([legacy isKindOfClass:NSArray.class]) {
            for (id value in legacy) {
                if (![value isKindOfClass:NSString.class]) continue;
                const char *path = [(NSString *)value fileSystemRepresentation];
                if (path) [payloads addObject:[NSData dataWithBytes:path length:strlen(path)]];
            }
        }
    }
    if (payloads.count == 0) {
        for (NSPasteboardType type in @[NSPasteboardTypePNG, NSPasteboardTypeTIFF]) {
            NSData *image = [pasteboard dataForType:type];
            if (image.length > 0 && image.length <= RailMaxImageBytes) {
                kind = 2;
                [payloads addObject:image];
                break;
            }
        }
    }
    if (payloads.count == 0) {
        NSData *text = [[pasteboard stringForType:NSPasteboardTypeString]
            dataUsingEncoding:NSUTF8StringEncoding];
        if (text.length > 0 && text.length <= RailMaxTextBytes) {
            kind = 1;
            [payloads addObject:text];
        }
    }
    if (payloads.count == 0) {
        return false;
    }

    NSMutableData *buffer = [NSMutableData dataWithLength:payloads.count * sizeof(RailEntry)];
    RailEntry *entries = buffer.mutableBytes;
    for (NSUInteger i = 0; i < payloads.count; i++) {
        NSData *data = payloads[i];
        entries[i] = (RailEntry){ kind, data.bytes, data.length };
    }
    return panel.onDrop(entries, payloads.count);
}

@implementation EdgeRailPanel
- (NSDragOperation)draggingSession:(NSDraggingSession *)session sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return context == NSDraggingContextOutsideApplication ? NSDragOperationCopy : NSDragOperationNone;
}
- (void)draggingSession:(NSDraggingSession *)session endedAtPoint:(NSPoint)point operation:(NSDragOperation)operation {
    self.draggingMedia = NO;
}
- (BOOL)canBecomeKeyWindow { return self.textEditing || self.browserFocused; }
- (BOOL)canBecomeMainWindow { return NO; }
- (BOOL)acceptsFirstResponder { return self.textEditing || self.browserFocused; }
- (void)windowDidBecomeKey:(NSNotification *)notification { self.onEvent(RailKeyChanged); }
- (void)windowDidResignKey:(NSNotification *)notification { self.onEvent(RailKeyChanged); }
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender {
    return [(EdgeRailSurface *)self.dropSurface draggingEntered:sender];
}
- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)sender {
    return [(EdgeRailSurface *)self.dropSurface draggingUpdated:sender];
}
- (void)draggingExited:(id<NSDraggingInfo>)sender {
    [(EdgeRailSurface *)self.dropSurface draggingExited:sender];
}
- (BOOL)prepareForDragOperation:(id<NSDraggingInfo>)sender {
    return rail_drag_operation(sender) != NSDragOperationNone;
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender {
    return [(EdgeRailSurface *)self.dropSurface performDragOperation:sender];
}
@end

@implementation EdgeRailSurface
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }

- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender {
    NSDragOperation operation = rail_drag_operation(sender);
    if (operation != NSDragOperationNone) {
        EdgeRailPanel *panel = self.panel;
        if (panel) { panel.onEvent(RailDragEntered); }
    }
    return operation;
}

- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)sender {
    NSDragOperation operation = rail_drag_operation(sender);
    EdgeRailPanel *panel = self.panel;
    if (panel && operation != NSDragOperationNone) panel.onEvent(RailDragOver);
    return operation;
}

- (void)draggingExited:(id<NSDraggingInfo>)sender {
    EdgeRailPanel *panel = self.panel;
    if (panel) { panel.onEvent(RailDragExited); }
}

- (BOOL)prepareForDragOperation:(id<NSDraggingInfo>)sender {
    return rail_drag_operation(sender) != NSDragOperationNone;
}

- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender {
    EdgeRailPanel *panel = self.panel;
    BOOL accepted = panel && rail_submit_drop(panel, sender);
    if (!accepted && panel) { panel.onEvent(RailDragExited); }
    return accepted;
}
@end

static BOOL rail_point_in_rect_inclusive_right(NSPoint p, NSRect r) {
    return p.x >= NSMinX(r) && p.x <= NSMaxX(r) && p.y >= NSMinY(r) && p.y < NSMaxY(r);
}

static BOOL rail_panel_point_in_pull_tab_zones(EdgeRailPanel *panel, NSPoint point) {
    return rail_point_in_rect_inclusive_right(point, panel.pullTabStripRect)
        || rail_point_in_rect_inclusive_right(point, panel.pullTabHitRect);
}

static void rail_panel_update_pull_tab_passthrough(EdgeRailPanel *panel) {
    if (!panel.pullTabHitMode) return;
    BOOL shouldIgnore = !rail_panel_point_in_pull_tab_zones(panel, NSEvent.mouseLocation);
    if (panel.ignoresMouseEvents != shouldIgnore) {
        panel.ignoresMouseEvents = shouldIgnore;
    }
}

static void rail_panel_release_text_focus(EdgeRailPanel *panel) {
    // Finish a click on a neighboring control before changing window ordering.
    if (!panel.textEditing && !panel.browserFocused && panel.isKeyWindow && !(NSEvent.pressedMouseButtons & 1)) {
        [panel orderOut:nil];
        [panel orderFrontRegardless];
    }
}

static BOOL rail_browser_has_dialog(EdgeRailPanel *panel) {
    return panel.attachedSheet != nil || (panel.browserFocused && NSApp.modalWindow != nil);
}

static void rail_activate_browser_panel(EdgeRailPanel *panel, WKWebView *browser) {
    BOOL needsResponder = !panel.browserFocused || !panel.isKeyWindow;
    panel.browserFocused = YES;
    if (needsResponder) [panel makeFirstResponder:browser];
    BOOL wasActive = NSApp.isActive;
    if (!wasActive) {
        if (@available(macOS 14.0, *)) {
            [NSApp activate];
        } else {
            [NSApp activateIgnoringOtherApps:YES];
        }
    }
    if (needsResponder || !wasActive) [panel makeKeyAndOrderFront:nil];
}

static void rail_clear_media_gesture(EdgeRailPanel *panel) {
    panel.mediaDown = nil;
    panel.mediaMoved = nil;
    panel.mediaURL = nil;
    panel.mediaPoster = nil;
}

static BOOL rail_start_media_drag(EdgeRailPanel *panel, NSEvent *event) {
    if (!panel.mediaURL || !panel.mediaDown || !event || panel.draggingMedia) return NO;
    NSPoint down = panel.mediaDown.locationInWindow;
    NSPoint current = event.locationInWindow;
    if (hypot(current.x - down.x, current.y - down.y) < 5) return NO;
    NSURL *file = panel.mediaURL;
    NSURL *poster = panel.mediaPoster;
    rail_clear_media_gesture(panel);
    if (![NSFileManager.defaultManager fileExistsAtPath:file.path]) return NO;
    NSImage *image = poster ? [[NSImage alloc] initWithContentsOfURL:poster] : nil;
    if (!image) image = [NSWorkspace.sharedWorkspace iconForFile:file.path];
    CGFloat scale = MIN(92 / MAX(1, image.size.width), 64 / MAX(1, image.size.height));
    NSSize size = NSMakeSize(image.size.width * scale, image.size.height * scale);
    NSView *surface = panel.contentView;
    NSPoint point = [surface convertPoint:current fromView:nil];
    NSDraggingItem *item = [[NSDraggingItem alloc] initWithPasteboardWriter:file];
    [item setDraggingFrame:NSMakeRect(point.x - size.width / 2, point.y - size.height / 2, size.width, size.height)
        contents:image];
    panel.draggingMedia = YES;
    NSDraggingSession *session = [surface beginDraggingSessionWithItems:@[item] event:event source:panel];
    if (!session) {
        panel.draggingMedia = NO;
        return NO;
    }
    session.animatesToStartingPositionsOnCancelOrFail = YES;
    return YES;
}

void rail_panel_arm_media_drag(void *handle, const char *path, const char *poster, double x, double y) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    NSEvent *down = panel.mediaDown;
    if (!down || panel.draggingMedia
        || NSProcessInfo.processInfo.systemUptime - down.timestamp > 1.0) return;
    NSPoint origin = [panel.shellView convertPoint:down.locationInWindow fromView:nil];
    NSRect bounds = panel.shellView.bounds;
    CGFloat cssY = panel.shellView.isFlipped ? origin.y : NSHeight(bounds) - origin.y;
    if (fabs(origin.x - x) > 7 || fabs(cssY - y) > 7) return;
    panel.mediaURL = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
    panel.mediaPoster = [NSURL fileURLWithFileSystemRepresentation:poster isDirectory:NO relativeToURL:nil];
    rail_start_media_drag(panel, panel.mediaMoved);
}

void *rail_panel_create(void *nativeWebView, RailEventCallback onEvent, RailDropCallback onDrop) {
    NSCAssert(NSThread.isMainThread, @"AppKit must run on the main thread");
    NSView *webview = (__bridge NSView *)nativeWebView;
    if (!webview) { return NULL; }
    EdgeRailPanel *panel = [[EdgeRailPanel alloc] initWithContentRect:NSMakeRect(0, 0, RailIdleWidth, 50)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.onEvent = onEvent;
    panel.onDrop = onDrop;
    panel.releasedWhenClosed = NO;
    panel.delegate = panel;
    panel.title = @"Janus";
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = NO;
    panel.floatingPanel = YES;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.acceptsMouseMovedEvents = YES;
    panel.animationBehavior = NSWindowAnimationBehaviorNone;
    panel.level = NSStatusWindowLevel;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
        | NSWindowCollectionBehaviorFullScreenAuxiliary
        | NSWindowCollectionBehaviorIgnoresCycle;

    EdgeRailSurface *surface = [[EdgeRailSurface alloc] initWithFrame:NSMakeRect(0, 0, RailIdleWidth, 50)];
    surface.panel = panel;
    surface.wantsLayer = YES;
    surface.layer.masksToBounds = YES;
    [surface registerForDraggedTypes:rail_drop_types()];
    [webview unregisterDraggedTypes];
    [webview removeFromSuperview];
    // Keep WebKit laid out at its final width. The AppKit surface clips it
    // from the left while collapsed, with the right edge staying in place.
    webview.frame = NSMakeRect(NSWidth(surface.bounds) - RailContentWidth, 0,
                               RailContentWidth, NSHeight(surface.bounds));
    webview.autoresizingMask = NSViewMinXMargin | NSViewHeightSizable;
    [surface addSubview:webview];
    panel.shellView = webview;

    // Give AppKit a drag destination above WebKit when a drag reaches the edge. Hide
    // the view during ordinary expanded interaction so WebKit owns clicks.
    EdgeRailSurface *dropSurface = [[EdgeRailSurface alloc] initWithFrame:surface.bounds];
    dropSurface.panel = panel;
    dropSurface.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [dropSurface registerForDraggedTypes:rail_drop_types()];
    [surface addSubview:dropSurface];
    panel.dropSurface = dropSurface;
    panel.contentView = surface;
    [panel registerForDraggedTypes:rail_drop_types()];
    [webview unregisterDraggedTypes];

    __weak EdgeRailPanel *weakPanel = panel;
    panel.railTimer = [NSTimer timerWithTimeInterval:0.035 repeats:YES block:^(__unused NSTimer *timer) {
        EdgeRailPanel *strongPanel = weakPanel;
        if (strongPanel && !strongPanel.draggingMedia && !rail_browser_has_dialog(strongPanel)) {
            rail_panel_release_text_focus(strongPanel);
            rail_panel_update_pull_tab_passthrough(strongPanel);
            strongPanel.onEvent(RailTick);
        }
    }];
    panel.railTimer.tolerance = 0.005;
    [NSRunLoop.mainRunLoop addTimer:panel.railTimer forMode:NSRunLoopCommonModes];

    NSEventMask pointerEvents = NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp
        | NSEventMaskLeftMouseDragged | NSEventMaskMouseMoved;
    panel.globalMonitor = [NSEvent addGlobalMonitorForEventsMatchingMask:pointerEvents handler:^(NSEvent *event) {
        EdgeRailPanel *strongPanel = weakPanel;
        if (!strongPanel) { return; }
        if (!strongPanel.isVisible || strongPanel.draggingMedia || rail_browser_has_dialog(strongPanel)) return;
        if (event.type == NSEventTypeMouseMoved) {
            if (strongPanel.pullTabHitMode) {
                rail_panel_update_pull_tab_passthrough(strongPanel);
            }
            return;
        }
        if (event.type == NSEventTypeLeftMouseUp) {
            rail_clear_media_gesture(strongPanel);
            return;
        }
        if (event.type == NSEventTypeLeftMouseDragged) {
            strongPanel.onEvent(RailPointerDrag);
            return;
        }

        rail_clear_media_gesture(strongPanel);
        NSPoint point = event.locationInWindow;
        if (event.window) { point = [event.window convertPointToScreen:point]; }
        if (strongPanel.pullTabHitMode) {
            if (strongPanel.ignoresMouseEvents && rail_point_in_rect_inclusive_right(point, strongPanel.pullTabHitRect)) {
                strongPanel.onEvent(RailEdgeClick);
            } else if (!rail_panel_point_in_pull_tab_zones(strongPanel, point)) {
                strongPanel.onEvent(RailOutside);
            }
            return;
        }
        NSRect frame = strongPanel.frame;
        NSRect strip = NSMakeRect(NSMaxX(frame) - RailIdleWidth, NSMinY(frame),
                                  RailIdleWidth, NSHeight(frame));
        if (strongPanel.ignoresMouseEvents && NSPointInRect(point, strip)) {
            strongPanel.onEvent(RailEdgeClick);
        } else if (!NSPointInRect(point, frame)) {
            strongPanel.onEvent(RailOutside);
        }
    }];
    NSEventMask localEvents = NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp
        | NSEventMaskLeftMouseDragged | NSEventMaskMouseMoved | NSEventMaskKeyDown;
    panel.localMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:localEvents handler:^NSEvent *(NSEvent *event) {
        EdgeRailPanel *strongPanel = weakPanel;
        // Other windows from this process can be native select menus. Global
        // clicks are monitored separately so those menus keep their interaction.
        if (!strongPanel || event.window != strongPanel) return event;
        if (event.type == NSEventTypeMouseMoved) {
            if (strongPanel.pullTabHitMode) {
                rail_panel_update_pull_tab_passthrough(strongPanel);
            }
            return event;
        }
        if (event.type == NSEventTypeLeftMouseUp) {
            rail_clear_media_gesture(strongPanel);
            return event;
        }
        if (event.type == NSEventTypeLeftMouseDragged) {
            strongPanel.mediaMoved = event;
            return rail_start_media_drag(strongPanel, event) ? nil : event;
        }
        WKWebView *browser = strongPanel.activeBrowser;
        if (event.type == NSEventTypeKeyDown) {
            const NSEventModifierFlags keys = NSEventModifierFlagCommand | NSEventModifierFlagShift
                | NSEventModifierFlagOption | NSEventModifierFlagControl;
            if (strongPanel.browserFocused && (event.modifierFlags & keys) == 0 && event.keyCode == 53) {
                strongPanel.onEvent(RailEscape);
                return nil;
            }
            if (strongPanel.browserFocused && browser && (event.modifierFlags & keys) == NSEventModifierFlagCommand
                && [event.charactersIgnoringModifiers.lowercaseString isEqualToString:@"r"]) {
                [browser reload];
                return nil;
            }
            return event;
        }
        if (NSWidth(strongPanel.frame) <= RailIdleWidth) {
            strongPanel.onEvent(RailEdgeClick);
            return nil;
        }
        rail_clear_media_gesture(strongPanel);
        strongPanel.mediaDown = event;
        NSPoint point = [strongPanel.contentView convertPoint:event.locationInWindow fromView:nil];
        if (browser && !browser.hidden && strongPanel.dropSurface.hidden && NSPointInRect(point, browser.frame)) {
            rail_activate_browser_panel(strongPanel, browser);
        } else if (strongPanel.browserFocused) {
            strongPanel.browserFocused = NO;
            [strongPanel makeFirstResponder:strongPanel.shellView];
        }
        return event;
    }];
    return (__bridge_retained void *)panel;
}

void rail_panel_destroy(void *handle) {
    EdgeRailPanel *panel = (__bridge_transfer EdgeRailPanel *)handle;
    [panel.railTimer invalidate];
    [panel.widthTimer invalidate];
    if (panel.globalMonitor) { [NSEvent removeMonitor:panel.globalMonitor]; }
    if (panel.localMonitor) { [NSEvent removeMonitor:panel.localMonitor]; }
    panel.delegate = nil;
    [panel close];
}

static uint32_t rail_screen_id(NSScreen *screen) {
    return [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
}

bool rail_panel_sample(uint32_t anchor, uint32_t preferred, RailScreen *result) {
    NSPoint pointer = NSEvent.mouseLocation;
    NSScreen *selected = nil;
    NSScreen *previous = nil;
    NSArray<NSScreen *> *screens = NSScreen.screens;
    for (NSScreen *screen in screens) {
        uint32_t identifier = rail_screen_id(screen);
        if (identifier == preferred) { previous = screen; }
        if (anchor && identifier == anchor) {
            selected = screen;
            break;
        }
    }
    if (!selected && previous) {
        // At a shared boundary, the current display still owns its exact right edge.
        NSRect frame = previous.frame;
        if (pointer.x == NSMaxX(frame) && pointer.y >= NSMinY(frame) && pointer.y < NSMaxY(frame)) {
            selected = previous;
        }
    }
    if (!selected) {
        for (NSScreen *screen in screens) {
            NSRect frame = screen.frame;
            if (NSPointInRect(pointer, frame)
                || (pointer.x == NSMaxX(frame) && pointer.y >= NSMinY(frame) && pointer.y < NSMaxY(frame))) {
                selected = screen;
                break;
            }
        }
    }
    selected = selected ?: NSScreen.mainScreen;
    if (!selected) { return false; }
    NSRect visible = selected.visibleFrame;
    *result = (RailScreen) {
        .id = rail_screen_id(selected),
        .right = NSMaxX(visible),
        .bottom = NSMinY(visible),
        .height = NSHeight(visible),
        .display_right = NSMaxX(selected.frame),
        .pointer_x = pointer.x,
        .pointer_y = pointer.y,
        .left_down = (NSEvent.pressedMouseButtons & 1) != 0,
        .reduce_motion = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion,
    };
    return true;
}

void rail_panel_frame(void *handle, double x, double y, double width, double height, double shellWidth) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    [panel setFrame:NSMakeRect(x, y, width, height) display:YES animate:NO];
    panel.shellView.frame = NSMakeRect(width - shellWidth, 0, shellWidth, height);
    [panel displayIfNeeded];
    if (!panel.isVisible) { [panel orderFrontRegardless]; }
}

void rail_panel_set_text_editing(void *handle, bool editing) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    panel.textEditing = editing;
    if (editing && !panel.isKeyWindow) {
        // WebKit asks for typing only after the pointer has hit an editable DOM
        // element. NSPanel borrows keyboard focus without activating the app.
        panel.browserFocused = NO;
        [panel makeFirstResponder:panel.shellView];
        [panel makeKeyWindow];
    } else if (!editing) {
        rail_panel_release_text_focus(panel);
    }
}

void rail_panel_animate_width(void *handle, bool active) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    if (active == (panel.widthTimer != nil)) return;
    if (!active) {
        [panel.widthTimer invalidate];
        panel.widthTimer = nil;
        return;
    }
    __weak EdgeRailPanel *weakPanel = panel;
    panel.widthTimer = [NSTimer timerWithTimeInterval:1.0 / 60.0 repeats:YES block:^(__unused NSTimer *timer) {
        EdgeRailPanel *strongPanel = weakPanel;
        if (strongPanel) strongPanel.onEvent(RailTick);
    }];
    [NSRunLoop.mainRunLoop addTimer:panel.widthTimer forMode:NSRunLoopCommonModes];
}

void rail_panel_attach_browser(void *handle, void *nativeBrowser) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    NSView *browser = (__bridge NSView *)nativeBrowser;
    browser.hidden = YES;
    [browser unregisterDraggedTypes];
    [browser removeFromSuperview];
    [panel.contentView addSubview:browser positioned:NSWindowBelow relativeTo:panel.dropSurface];
}

void rail_panel_browser_bounds(void *handle, void *nativeBrowser, double x, double top, double width, double height) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    NSView *browser = (__bridge NSView *)nativeBrowser;
    NSRect bounds = panel.contentView.bounds;
    CGFloat contentWidth = MAX(0.0, MIN(width, NSWidth(bounds) - x));
    CGFloat contentHeight = MAX(0.0, MIN(height, NSHeight(bounds) - top));
    browser.frame = NSMakeRect(x, NSHeight(bounds) - top - contentHeight, contentWidth, contentHeight);
}

void rail_panel_active_browser(void *handle, void *nativeBrowser) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    WKWebView *browser = (__bridge WKWebView *)nativeBrowser;
    if (panel.activeBrowser == browser) return;
    panel.activeBrowser = browser;
    if (panel.browserFocused) {
        panel.browserFocused = NO;
        [panel makeFirstResponder:panel.shellView];
        rail_panel_release_text_focus(panel);
    }
}

void rail_browser_action(void *nativeBrowser, uint32_t action) {
    WKWebView *browser = (__bridge WKWebView *)nativeBrowser;
    if (action == 0) [browser goBack];
    if (action == 1) [browser goForward];
    if (action == 2) [browser reload];
}

// Keep Wry's UI delegate for nested popups, permissions and file selection.
@interface EdgeRailPopupDelegate : NSObject <WKUIDelegate>
@property(nonatomic, strong) id<WKUIDelegate> original;
@end

@implementation EdgeRailPopupDelegate
- (BOOL)respondsToSelector:(SEL)selector {
    return [super respondsToSelector:selector] || [self.original respondsToSelector:selector];
}

- (id)forwardingTargetForSelector:(SEL)selector {
    if ([self.original respondsToSelector:selector]) return self.original;
    return [super forwardingTargetForSelector:selector];
}

- (void)webViewDidClose:(WKWebView *)webView {
    __weak NSWindow *window = webView.window;
    // Let WebKit finish handling window.close() before Tauri tears down the view.
    dispatch_async(dispatch_get_main_queue(), ^{ [window performClose:nil]; });
}
@end

void rail_browser_prepare_popup(void *nativeBrowser) {
    static char delegateKey;
    WKWebView *browser = (__bridge WKWebView *)nativeBrowser;
    EdgeRailPopupDelegate *delegate = [EdgeRailPopupDelegate new];
    delegate.original = browser.UIDelegate;
    objc_setAssociatedObject(browser, &delegateKey, delegate, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    browser.UIDelegate = delegate;
    browser.window.collectionBehavior |= NSWindowCollectionBehaviorFullScreenAuxiliary;
}

void rail_panel_ignore_mouse(void *handle, bool ignore) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    panel.ignoresMouseEvents = ignore;
}

void rail_panel_set_pull_tab_hit_zone(
    void *handle,
    bool active,
    double stripX, double stripY, double stripW, double stripH,
    double tabX, double tabY, double tabW, double tabH
) {
    // All coordinates (stripRect, tabRect, NSEvent.mouseLocation) use AppKit's bottom-up
    // global screen coordinate space, so centered mid_y aligns symmetrically with CSS top: 50%.
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    panel.pullTabHitMode = active;
    panel.pullTabStripRect = NSMakeRect(stripX, stripY, stripW, stripH);
    panel.pullTabHitRect = NSMakeRect(tabX, tabY, tabW, tabH);
    if (active) {
        rail_panel_update_pull_tab_passthrough(panel);
    }
}

void rail_panel_set_drop_target(void *handle, bool active) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    panel.dropSurface.hidden = !active;
}

void rail_panel_visible(void *handle, bool visible) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    if (visible) [panel orderFrontRegardless];
    else [panel orderOut:nil];
}

bool rail_panel_is_key(void *handle) {
    EdgeRailPanel *panel = (__bridge EdgeRailPanel *)handle;
    return panel.isKeyWindow;
}

bool rail_copy_image(const uint8_t *bytes, size_t length) {
    @autoreleasepool {
        NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
        [pasteboard clearContents];
        return [pasteboard setData:[NSData dataWithBytes:bytes length:length] forType:NSPasteboardTypePNG];
    }
}

void rail_browser_user_agent(void *nativeBrowser, const char *agent) {
    WKWebView *browser = (__bridge WKWebView *)nativeBrowser;
    browser.customUserAgent = agent ? [NSString stringWithUTF8String:agent] : nil;
}

bool rail_safari_user_agent(char *buffer, size_t capacity) {
    @autoreleasepool {
        NSURL *safariURL = [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:@"com.apple.Safari"];
        if (!safariURL) return false;
        id version = [[NSBundle bundleWithURL:safariURL] objectForInfoDictionaryKey:@"CFBundleShortVersionString"];
        if (![version isKindOfClass:NSString.class] || [version length] == 0) return false;
        NSString *agent = [NSString stringWithFormat:
            @"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/%@ Safari/605.1.15",
            version];
        return [agent getCString:buffer maxLength:capacity encoding:NSUTF8StringEncoding];
    }
}
