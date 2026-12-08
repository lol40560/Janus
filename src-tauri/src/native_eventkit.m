#import <EventKit/EventKit.h>

typedef void (*RailReply)(void *, const uint8_t *, size_t, bool);

static EKEventStore *rail_event_store(void) {
    static EKEventStore *store;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ store = [EKEventStore new]; });
    return store;
}

static BOOL rail_has_access(EKEntityType type) {
    // Authorized and FullAccess share the same value across macOS versions.
    return [EKEventStore authorizationStatusForEntityType:type] == (EKAuthorizationStatus)3;
}

static void rail_reply(void *context, RailReply reply, id object, NSString *error) {
    NSData *data = error ? [error dataUsingEncoding:NSUTF8StringEncoding]
        : [NSJSONSerialization dataWithJSONObject:object ?: @{} options:0 error:NULL];
    if (!data) {
        data = [@"EventKit returned an unreadable response." dataUsingEncoding:NSUTF8StringEncoding];
        error = @"error";
    }
    reply(context, data.bytes, data.length, error == nil);
}

static NSNumber *rail_timestamp(NSDate *date) {
    return @(llround(date.timeIntervalSince1970 * 1000.0));
}

static NSString *rail_calendar_color(EKCalendar *calendar) {
    CGColorRef color = calendar.CGColor;
    if (!color) return @"";
    CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGColorRef converted = CGColorCreateCopyByMatchingToColorSpace(rgb, kCGRenderingIntentDefault, color, NULL);
    CGColorSpaceRelease(rgb);
    if (!converted) return @"";
    const CGFloat *components = CGColorGetComponents(converted);
    NSString *result = [NSString stringWithFormat:@"#%02X%02X%02X",
        (unsigned)llround(components[0] * 255), (unsigned)llround(components[1] * 255),
        (unsigned)llround(components[2] * 255)];
    CGColorRelease(converted);
    return result;
}

static id rail_optional(id value) { return value ?: NSNull.null; }

static NSDate *rail_local_date(NSCalendar *clock, id day) {
    if (![day isKindOfClass:NSString.class]) return nil;
    NSDateFormatter *format = [NSDateFormatter new];
    format.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
    format.calendar = clock;
    format.timeZone = clock.timeZone;
    format.dateFormat = @"yyyy-MM-dd";
    format.lenient = NO;
    return [format dateFromString:day];
}

static void rail_snapshot(EKEventStore *store, NSDictionary *args, void *context, RailReply reply) {
    BOOL eventsWanted = [args[@"calendarEnabled"] boolValue];
    BOOL remindersWanted = [args[@"remindersEnabled"] boolValue];
    BOOL showEvents = eventsWanted && rail_has_access(EKEntityTypeEvent);
    BOOL showReminders = remindersWanted && rail_has_access(EKEntityTypeReminder);
    NSCalendar *clock = [NSCalendar calendarWithIdentifier:NSCalendarIdentifierGregorian];
    NSDate *today = [clock startOfDayForDate:NSDate.date];
    NSDate *start = rail_local_date(clock, args[@"startDay"]) ?: today;
    NSDate *end = rail_local_date(clock, args[@"endDay"])
        ?: [clock dateByAddingUnit:NSCalendarUnitDay value:1 toDate:start options:0];

    NSMutableArray *calendars = [NSMutableArray array];
    NSMutableArray *events = [NSMutableArray array];
    if (showEvents) {
        for (EKCalendar *calendar in [store calendarsForEntityType:EKEntityTypeEvent]) {
            [calendars addObject:@{@"id":calendar.calendarIdentifier, @"name":calendar.title,
                @"writable":@(calendar.allowsContentModifications)}];
        }
        NSPredicate *predicate = [store predicateForEventsWithStartDate:start endDate:end calendars:nil];
        for (EKEvent *event in [store eventsMatchingPredicate:predicate]) {
            [events addObject:@{
                @"id":event.eventIdentifier ?: event.calendarItemIdentifier ?: @"",
                @"title":event.title ?: @"Untitled event", @"start":rail_timestamp(event.startDate),
                @"end":rail_timestamp(event.endDate), @"allDay":@(event.allDay),
                @"calendarId":event.calendar.calendarIdentifier ?: @"", @"calendarName":event.calendar.title ?: @"Calendar",
                @"color":rail_calendar_color(event.calendar), @"status":@(event.status),
                @"location":rail_optional(event.location), @"url":rail_optional(event.URL.absoluteString)
            }];
        }
    }

    NSMutableDictionary *result = [@{@"calendars":calendars, @"events":events, @"reminders":@[],
        @"calendarAuthorized":@(!eventsWanted || showEvents),
        @"remindersAuthorized":@(!remindersWanted || showReminders)} mutableCopy];
    if (!showReminders) {
        rail_reply(context, reply, result, nil);
        return;
    }
    NSPredicate *predicate = [store predicateForIncompleteRemindersWithDueDateStarting:nil ending:nil calendars:nil];
    [store fetchRemindersMatchingPredicate:predicate completion:^(NSArray<EKReminder *> *reminders) {
        NSMutableArray *items = [NSMutableArray array];
        for (EKReminder *item in reminders) {
            NSDateComponents *components = item.dueDateComponents;
            NSDate *date = components ? [clock dateFromComponents:components] : nil;
            if (!date && ![clock isDate:start inSameDayAsDate:today]) continue;
            if (date && ([date compare:start] == NSOrderedAscending || [date compare:end] != NSOrderedAscending)) continue;
            [items addObject:@{@"id":item.calendarItemIdentifier, @"title":item.title ?: @"Untitled reminder",
                @"list":item.calendar.title ?: @"Reminders", @"due":date ? rail_timestamp(date) : (id)NSNull.null}];
        }
        result[@"reminders"] = items;
        rail_reply(context, reply, result, nil);
    }];
}

void rail_eventkit_watch(void (*changed)(void)) {
    dispatch_async(dispatch_get_main_queue(), ^{
        static id observer;
        if (observer) return;
        observer = [NSNotificationCenter.defaultCenter addObserverForName:EKEventStoreChangedNotification
            object:rail_event_store() queue:NSOperationQueue.mainQueue usingBlock:^(__unused NSNotification *note) {
                changed();
            }];
    });
}

void rail_eventkit_call(uint32_t operation, const uint8_t *bytes, size_t length, void *context, RailReply reply) {
    NSData *json = [NSData dataWithBytes:bytes length:length];
    dispatch_async(dispatch_get_main_queue(), ^{
        NSDictionary *args = [NSJSONSerialization JSONObjectWithData:json options:0 error:NULL];
        EKEventStore *store = rail_event_store();
        if (operation <= 1) {
            EKEntityType type = operation == 0 ? EKEntityTypeEvent : EKEntityTypeReminder;
            if (rail_has_access(type)) { rail_reply(context, reply, @{@"granted":@YES}, nil); return; }
            void (^complete)(BOOL, NSError *) = ^(BOOL granted, __unused NSError *error) {
                rail_reply(context, reply, @{@"granted":@(granted)}, nil);
            };
            if (@available(macOS 14.0, *)) {
                if (type == EKEntityTypeEvent) [store requestFullAccessToEventsWithCompletion:complete];
                else [store requestFullAccessToRemindersWithCompletion:complete];
            } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                [store requestAccessToEntityType:type completion:complete];
#pragma clang diagnostic pop
            }
            return;
        }
        if (operation == 2) { rail_snapshot(store, args, context, reply); return; }

        BOOL isEvent = operation == 5;
        if (!rail_has_access(isEvent ? EKEntityTypeEvent : EKEntityTypeReminder)) {
            rail_reply(context, reply, nil, @"Allow access in System Settings → Privacy & Security.");
            return;
        }

        NSError *error = nil;
        NSString *identifier = nil;
        if (operation == 3) {
            EKReminder *item = (EKReminder *)[store calendarItemWithIdentifier:args[@"id"]];
            if (![item isKindOfClass:EKReminder.class]) {
                rail_reply(context, reply, nil, @"This reminder is no longer available.");
                return;
            }
            item.completed = YES;
            if ([store saveReminder:item commit:YES error:&error]) identifier = item.calendarItemIdentifier;
        } else if (operation == 4) {
            EKCalendar *calendar = store.defaultCalendarForNewReminders;
            if (calendar.allowsContentModifications) {
                EKReminder *item = [EKReminder reminderWithEventStore:store];
                item.title = args[@"title"];
                item.calendar = calendar;
                NSCalendar *clock = [NSCalendar calendarWithIdentifier:NSCalendarIdentifierGregorian];
                NSDate *due = rail_local_date(clock, args[@"day"]);
                if (due) {
                    item.dueDateComponents = [clock components:NSCalendarUnitYear | NSCalendarUnitMonth
                        | NSCalendarUnitDay fromDate:due];
                }
                if ([store saveReminder:item commit:YES error:&error]) identifier = item.calendarItemIdentifier;
            }
        } else if (isEvent) {
            id requested = args[@"calendarId"];
            EKCalendar *calendar = [requested isKindOfClass:NSString.class]
                ? [store calendarWithIdentifier:requested] : store.defaultCalendarForNewEvents;
            if (calendar.allowsContentModifications) {
                EKEvent *event = [EKEvent eventWithEventStore:store];
                event.calendar = calendar;
                event.title = args[@"title"];
                event.startDate = [NSDate dateWithTimeIntervalSince1970:[args[@"start"] doubleValue] / 1000.0];
                event.endDate = [NSDate dateWithTimeIntervalSince1970:[args[@"end"] doubleValue] / 1000.0];
                if ([store saveEvent:event span:EKSpanThisEvent commit:YES error:&error]) identifier = event.eventIdentifier;
            }
        }
        if (identifier.length) rail_reply(context, reply, @{@"id":identifier}, nil);
        else rail_reply(context, reply, nil, error.localizedDescription ?: @"No writable destination is available.");
    });
}
