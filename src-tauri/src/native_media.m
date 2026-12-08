#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <ImageIO/ImageIO.h>

typedef struct { uint32_t width, height; uint64_t duration; } RailMediaMetadata;
typedef void (*RailMediaReply)(void *, const uint8_t *, size_t);

void rail_choose_media_folders(void *context, RailMediaReply reply) {
    static NSOpenPanel *picker;
    if (picker) {
        [picker makeKeyAndOrderFront:nil];
        reply(context, NULL, 0);
        return;
    }
    picker = NSOpenPanel.openPanel;
    picker.title = @"Watched Media Folder";
    picker.prompt = @"Watch";
    picker.canChooseDirectories = YES;
    picker.canChooseFiles = NO;
    picker.allowsMultipleSelection = YES;
    picker.canCreateDirectories = NO;
    [NSApp activateIgnoringOtherApps:YES];
    [picker beginWithCompletionHandler:^(NSModalResponse result) {
        NSMutableArray *paths = [NSMutableArray array];
        if (result == NSModalResponseOK) {
            for (NSURL *url in picker.URLs) {
                if (url.isFileURL && url.path) [paths addObject:url.path];
            }
        }
        picker = nil;
        NSData *json = [NSJSONSerialization dataWithJSONObject:paths options:0 error:NULL];
        reply(context, json.bytes, json.length);
    }];
}

void rail_choose_obsidian_vault(void *context, RailMediaReply reply) {
    static NSOpenPanel *picker;
    if (picker) {
        [picker makeKeyAndOrderFront:nil];
        reply(context, NULL, 0);
        return;
    }
    picker = NSOpenPanel.openPanel;
    picker.title = @"Select Obsidian Vault";
    picker.prompt = @"Select";
    picker.canChooseDirectories = YES;
    picker.canChooseFiles = NO;
    picker.allowsMultipleSelection = NO;
    picker.canCreateDirectories = NO;
    [NSApp activateIgnoringOtherApps:YES];
    [picker beginWithCompletionHandler:^(NSModalResponse result) {
        NSMutableArray *paths = [NSMutableArray array];
        if (result == NSModalResponseOK && picker.URL.isFileURL && picker.URL.path) {
            [paths addObject:picker.URL.path];
        }
        picker = nil;
        NSData *json = [NSJSONSerialization dataWithJSONObject:paths options:0 error:NULL];
        reply(context, json.bytes, json.length);
    }];
}

static CGImageRef rail_image_frame(NSURL *url, uint32_t limit, RailMediaMetadata *info) {
    NSDictionary *noCache = @{(__bridge NSString *)kCGImageSourceShouldCache: @NO};
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url,
        (__bridge CFDictionaryRef)noCache);
    if (!source) return NULL;
    NSDictionary *metadata = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
    uint32_t width = [metadata[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedIntValue];
    uint32_t height = [metadata[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedIntValue];
    unsigned orientation = [metadata[(__bridge NSString *)kCGImagePropertyOrientation] unsignedIntValue];
    info->width = orientation >= 5 && orientation <= 8 ? height : width;
    info->height = orientation >= 5 && orientation <= 8 ? width : height;
    // Full resolution for clipboard, downsample during decode for all other views.
    uint32_t size = limit ?: MAX(width, height);
    NSDictionary *options = @{(__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
        (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
        (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @(MAX(1, size))};
    CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
    CFRelease(source);
    return image;
}

// These synchronous AVFoundation entry points support macOS 12. Rust calls this
// on a bounded blocking worker, never on the main thread.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
static CGImageRef rail_video_frame(NSURL *url, uint32_t limit, RailMediaMetadata *info) {
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:@{AVURLAssetPreferPreciseDurationAndTimingKey: @YES}];
    double seconds = CMTimeGetSeconds(asset.duration);
    if (!isfinite(seconds) || seconds <= 0) return NULL;
    info->duration = (uint64_t)llround(seconds * 1000);
    AVAssetImageGenerator *generator = [AVAssetImageGenerator assetImageGeneratorWithAsset:asset];
    generator.appliesPreferredTrackTransform = YES;
    generator.maximumSize = CGSizeMake(limit, limit);
    generator.requestedTimeToleranceBefore = generator.requestedTimeToleranceAfter = CMTimeMake(1, 8);
    double poster = seconds > 0.5 ? 0.5 : seconds / 2;
    CGImageRef image = [generator copyCGImageAtTime:CMTimeMakeWithSeconds(poster, 600)
        actualTime:NULL error:NULL];
    if (!image) {
        generator.requestedTimeToleranceAfter = kCMTimePositiveInfinity;
        image = [generator copyCGImageAtTime:kCMTimeZero actualTime:NULL error:NULL];
    }
    return image;
}
#pragma clang diagnostic pop

bool rail_render_media(const char *path, bool video, uint32_t limit, bool png, RailMediaMetadata *info,
    void *context, RailMediaReply reply) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        CGImageRef image = video ? rail_video_frame(url, limit, info) : rail_image_frame(url, limit, info);
        if (!image) return false;
        NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithCGImage:image];
        CGImageRelease(image);
        NSData *bytes = [bitmap representationUsingType:png ? NSBitmapImageFileTypePNG : NSBitmapImageFileTypeJPEG
            properties:png ? @{} : @{NSImageCompressionFactor: @0.78}];
        if (!bytes.length) return false;
        reply(context, bytes.bytes, bytes.length);
        return true;
    }
}

bool rail_trash_media(const char *path) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        return [NSFileManager.defaultManager trashItemAtURL:url resultingItemURL:nil error:nil];
    }
}
