#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <Security/Security.h>

typedef void (*RailBytes)(void *, const uint8_t *, size_t);
typedef void (*RailImage)(void *, const uint8_t *, size_t, uint32_t, uint32_t);

void rail_focus_chime(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [[NSSound soundNamed:@"Tink"] play];
    });
}

bool rail_clipboard_read(void *context, void (*receive)(void *, uint32_t, const uint8_t *, size_t)) {
    @autoreleasepool {
        NSPasteboard *clipboard = NSPasteboard.generalPasteboard;
        for (NSPasteboardType type in @[NSPasteboardTypePNG, NSPasteboardTypeTIFF]) {
            NSData *image = [clipboard dataForType:type];
            if (image.length > 0 && image.length <= 64 * 1024 * 1024) {
                receive(context, 2, image.bytes, image.length);
                return true;
            }
        }
        NSData *text = [[clipboard stringForType:NSPasteboardTypeString] dataUsingEncoding:NSUTF8StringEncoding];
        if (text.length > 0 && text.length <= 1024 * 1024) {
            receive(context, 1, text.bytes, text.length);
            return true;
        }
        return false;
    }
}

bool rail_decode_apple_image(const uint8_t *bytes, size_t length, void *context, RailImage receive) {
    @autoreleasepool {
        NSData *input = [NSData dataWithBytes:bytes length:length];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)input, NULL);
        if (!source) return false;
        NSDictionary *metadata = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
        uint32_t width = [metadata[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedIntValue];
        uint32_t height = [metadata[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedIntValue];
        unsigned orientation = [metadata[(__bridge NSString *)kCGImagePropertyOrientation] unsignedIntValue];
        if (orientation >= 5 && orientation <= 8) {
            uint32_t swap = width;
            width = height;
            height = swap;
        }
        NSDictionary *options = @{(__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
             (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
             (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @2048};
        CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
        CFRelease(source);
        if (!image) return false;
        NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithCGImage:image];
        CGImageRelease(image);
        NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        if (!png.length) return false;
        receive(context, png.bytes, png.length, width ?: (uint32_t)bitmap.pixelsWide,
            height ?: (uint32_t)bitmap.pixelsHigh);
        return true;
    }
}

static NSDictionary *rail_key_query(const char *account) {
    return @{(__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
             (__bridge id)kSecAttrService: @"com.edgerail.mac.remote-ai",
             (__bridge id)kSecAttrAccount: [NSString stringWithUTF8String:account]};
}

int32_t rail_key_read(const char *account, void *context, RailBytes receive) {
    @autoreleasepool {
        NSMutableDictionary *query = [rail_key_query(account) mutableCopy];
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef result = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
        if (status == errSecItemNotFound) return 0;
        if (status != errSecSuccess) return status;
        NSData *data = CFBridgingRelease(result);
        receive(context, data.bytes, data.length);
        return 0;
    }
}

int32_t rail_key_write(const char *account, const uint8_t *bytes, size_t length) {
    @autoreleasepool {
        NSDictionary *query = rail_key_query(account);
        if (!length) {
            OSStatus status = SecItemDelete((__bridge CFDictionaryRef)query);
            return status == errSecItemNotFound ? 0 : status;
        }
        NSData *value = [NSData dataWithBytes:bytes length:length];
        NSDictionary *updates = @{(__bridge id)kSecValueData: value};
        OSStatus status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)updates);
        if (status != errSecItemNotFound) return status;
        NSMutableDictionary *item = [query mutableCopy];
        [item addEntriesFromDictionary:updates];
        return SecItemAdd((__bridge CFDictionaryRef)item, NULL);
    }
}

typedef void (*RailPowerCallback)(uint32_t event);
static id rail_sleep_observer = nil;
static id rail_wake_observer = nil;

void rail_power_unsubscribe(void) {
    NSNotificationCenter *center = [[NSWorkspace sharedWorkspace] notificationCenter];
    if (rail_sleep_observer) {
        [center removeObserver:rail_sleep_observer];
        rail_sleep_observer = nil;
    }
    if (rail_wake_observer) {
        [center removeObserver:rail_wake_observer];
        rail_wake_observer = nil;
    }
}

void rail_power_subscribe(RailPowerCallback callback) {
    rail_power_unsubscribe();
    if (!callback) return;
    NSNotificationCenter *center = [[NSWorkspace sharedWorkspace] notificationCenter];
    rail_sleep_observer = [center addObserverForName:NSWorkspaceWillSleepNotification
                                              object:nil
                                               queue:nil
                                          usingBlock:^(__unused NSNotification *note) {
        callback(1);
    }];
    rail_wake_observer = [center addObserverForName:NSWorkspaceDidWakeNotification
                                             object:nil
                                              queue:nil
                                         usingBlock:^(__unused NSNotification *note) {
        callback(2);
    }];
}
