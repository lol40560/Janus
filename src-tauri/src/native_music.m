#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

typedef NSAppleEventDescriptor RailEvent;
typedef void (*RailMusicReceiver)(void *, const uint8_t *, size_t);

enum { RailMusicReady, RailMusicMissing, RailMusicClosed, RailMusicConsent,
       RailMusicDenied, RailMusicUnavailable };

static uint32_t railMusicStatus(OSStatus status) {
    switch (status) {
        case noErr: return RailMusicReady;
        case procNotFound: return RailMusicClosed;
        case errAEEventWouldRequireUserConsent: return RailMusicConsent;
        case errAEEventNotPermitted: return RailMusicDenied;
        default: return RailMusicUnavailable;
    }
}

static RailEvent *railMusicProperty(DescType property, RailEvent *container) {
    RailEvent *record = [RailEvent recordDescriptor];
    [record setDescriptor:[RailEvent descriptorWithTypeCode:cProperty] forKeyword:keyAEDesiredClass];
    [record setDescriptor:[RailEvent descriptorWithEnumCode:formPropertyID] forKeyword:keyAEKeyForm];
    [record setDescriptor:[RailEvent descriptorWithTypeCode:property] forKeyword:keyAEKeyData];
    [record setDescriptor:container ?: [RailEvent nullDescriptor] forKeyword:keyAEContainer];
    return [record coerceToDescriptorType:typeObjectSpecifier];
}

static RailEvent *railMusicEvent(RailEvent *target, AEEventClass suite, AEEventID command,
                                RailEvent *object, RailEvent *value, OSStatus *status) {
    RailEvent *event = [RailEvent appleEventWithEventClass:suite eventID:command
                                       targetDescriptor:target returnID:kAutoGenerateReturnID
                                           transactionID:kAnyTransactionID];
    if (object) [event setParamDescriptor:object forKeyword:keyDirectObject];
    if (value) [event setParamDescriptor:value forKeyword:keyAEData];
    NSError *error = nil;
    NSAppleEventSendOptions options = NSAppleEventSendWaitForReply | NSAppleEventSendNeverInteract;
    options |= (NSAppleEventSendOptions)kAEDoNotPromptForUserConsent;
    RailEvent *reply = [event sendEventWithOptions:options timeout:1.0 error:&error];
    if (!reply) {
        *status = error ? (OSStatus)error.code : errAEEventFailed;
        return nil;
    }
    *status = [reply paramDescriptorForKeyword:keyErrorNumber].int32Value;
    return [reply paramDescriptorForKeyword:keyDirectObject];
}

static RailEvent *railMusicGet(RailEvent *target, DescType property, RailEvent *container, OSStatus *status) {
    return railMusicEvent(target, kAECoreSuite, kAEGetData, railMusicProperty(property, container), nil, status);
}

static NSString *railTrackText(RailEvent *target, DescType property, RailEvent *track) {
    OSStatus status;
    return railMusicGet(target, property, track, &status).stringValue ?: @"";
}

static NSString *railTrackArtwork(RailEvent *target, RailEvent *track) {
    NSString *address = railTrackText(target, 'aUrl', track);
    NSURLComponents *url = [NSURLComponents componentsWithString:address];
    if (![url.scheme isEqualToString:@"https"] || url.user || url.password || url.port) return nil;
    if (![@[@"i.scdn.co", @"image-cdn-ak.spotifycdn.com"] containsObject:url.host.lowercaseString]) return nil;
    return address;
}

static NSData *railMusicSnapshot(OSType state, double position, int volume, NSDictionary *track) {
    if (!isfinite(position)) position = 0;
    return [NSJSONSerialization dataWithJSONObject:@{
        @"playing": [NSNumber numberWithBool:state == 'kPSP'],
        @"position": @(MAX(0, position)),
        @"volume": @(MIN(100, MAX(0, volume))),
        @"track": track ?: NSNull.null
    } options:0 error:nil];
}

uint32_t rail_spotify(uint32_t action, double value, void *context, RailMusicReceiver receive) {
    @autoreleasepool {
        NSString *identifier = @"com.spotify.client";
        NSRunningApplication *running = [NSRunningApplication runningApplicationsWithBundleIdentifier:identifier].firstObject;
        if (!running) {
            return [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:identifier]
                ? RailMusicClosed : RailMusicMissing;
        }
        // Target the running process so a background refresh cannot launch Spotify.
        RailEvent *target = [RailEvent descriptorWithProcessIdentifier:running.processIdentifier];
        OSStatus status = AEDeterminePermissionToAutomateTarget(target.aeDesc,
                                                               kAECoreSuite, kAEGetData, action == 1);
        if (status != noErr) return railMusicStatus(status);

        switch (action) {
            case 0: case 1: break;
            case 2: case 3: case 4: {
                const AEEventID controls[] = {'PlPs', 'Prev', 'Next'};
                railMusicEvent(target, 'spfy', controls[action - 2], nil, nil, &status);
                break;
            }
            case 5: case 6: {
                RailEvent *property = railMusicProperty(action == 5 ? 'pPos' : 'pVol', nil);
                RailEvent *parameter = action == 5 ? [RailEvent descriptorWithDouble:value]
                                                   : [RailEvent descriptorWithInt32:(int32_t)value];
                railMusicEvent(target, kAECoreSuite, kAESetData, property, parameter, &status);
                break;
            }
            default: return RailMusicUnavailable;
        }
        if (status != noErr) return railMusicStatus(status);

        OSType state = railMusicGet(target, 'pPlS', nil, &status).enumCodeValue;
        if (status != noErr) return railMusicStatus(status);
        double position = railMusicGet(target, 'pPos', nil, &status).doubleValue;
        int volume = railMusicGet(target, 'pVol', nil, &status).int32Value;
        RailEvent *track = railMusicProperty('pTrk', nil);
        NSString *title = railTrackText(target, 'pnam', track);
        NSDictionary *metadata = nil;
        if (title.length > 0) {
            // Spotify reports track duration in milliseconds and position in seconds.
            double duration = railMusicGet(target, 'pDur', track, &status).int32Value / 1000.0;
            metadata = @{
                @"title": title, @"artist": railTrackText(target, 'pArt', track),
                @"album": railTrackText(target, 'pAlb', track), @"id": railTrackText(target, 'ID  ', track),
                @"duration": @(MAX(0, duration)), @"artwork": railTrackArtwork(target, track) ?: NSNull.null
            };
        }
        NSData *snapshot = railMusicSnapshot(state, position, volume, metadata);
        if (!snapshot.length) return RailMusicUnavailable;
        receive(context, snapshot.bytes, snapshot.length);
        return RailMusicReady;
    }
}
