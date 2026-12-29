#import <Cocoa/Cocoa.h>
#import <CoreGraphics/CoreGraphics.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef enum {
    FB_TRAY_ACTION_OPEN_CONSOLE = 1,
    FB_TRAY_ACTION_COPY_URL = 2,
    FB_TRAY_ACTION_PAUSE_ALL = 3,
    FB_TRAY_ACTION_RESUME_ALL = 4,
    FB_TRAY_ACTION_OPEN_LOG = 5,
    FB_TRAY_ACTION_QUIT = 6,
} FlowBenchTrayAction;

typedef struct {
    char status_line[160];
    char detail_line[224];
    char toggle_label[80];
    char badge_title[24];
    uint8_t scheduler_paused;
    char toggle_confirm_title[160];
    char toggle_confirm_message[384];
    char toggle_confirm_button[64];
} FlowBenchTraySnapshot;

typedef void (*FlowBenchTraySnapshotFn)(void *ctx, FlowBenchTraySnapshot *out_snapshot);
typedef void (*FlowBenchTrayActionFn)(void *ctx, int32_t action);

static NSString *fbStringFromC(const char *s) {
    if (!s || s[0] == '\0') {
        return @"";
    }
    NSString *str = [NSString stringWithUTF8String:s];
    return str ?: @"";
}

static NSImage *fbBuildTemplateImage(
    const uint8_t *b1, size_t l1,
    const uint8_t *b2, size_t l2,
    const uint8_t *b3, size_t l3
) {
    const NSSize pointSize = NSMakeSize(18.0, 18.0);
    NSImage *image = [[NSImage alloc] initWithSize:pointSize];
    const uint8_t *bufs[3] = { b1, b2, b3 };
    size_t lens[3] = { l1, l2, l3 };

    for (int i = 0; i < 3; i++) {
        if (!bufs[i] || lens[i] == 0) {
            continue;
        }
        NSData *data = [NSData dataWithBytes:bufs[i] length:lens[i]];
        NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:data];
        if (rep) {
            // Set logical point size to 18x18pt so 36px=@2x and 54px=@3x render at Retina sharpness.
            [rep setSize:pointSize];
            [image addRepresentation:rep];
        }
    }

    [image setTemplate:YES];
    return image;
}

@interface FlowBenchTrayController : NSObject <NSMenuDelegate>
@property (nonatomic, assign) void *ctx;
@property (nonatomic, assign) FlowBenchTraySnapshotFn snapshotCb;
@property (nonatomic, assign) FlowBenchTrayActionFn actionCb;
@property (nonatomic, strong) NSStatusItem *statusItem;
@property (nonatomic, strong) NSMenuItem *statusHeaderItem;
@property (nonatomic, strong) NSMenuItem *detailItem;
@property (nonatomic, strong) NSMenuItem *toggleSchedulerItem;
- (void)refreshSnapshot;
- (void)setBadgeTitle:(NSString *)badge;
@end

static __weak FlowBenchTrayController *g_tray_controller = nil;
static atomic_bool g_stop_requested = ATOMIC_VAR_INIT(false);

@implementation FlowBenchTrayController

- (void)setBadgeTitle:(NSString *)badge {
    NSStatusBarButton *button = self.statusItem.button;
    if (!button) {
        return;
    }
    if (badge.length == 0) {
        button.title = @"";
        button.attributedTitle = [[NSAttributedString alloc] initWithString:@""];
        return;
    }
    NSDictionary *attrs = @{
        NSFontAttributeName: [NSFont monospacedDigitSystemFontOfSize:12.0 weight:NSFontWeightMedium],
    };
    button.attributedTitle = [[NSAttributedString alloc] initWithString:badge attributes:attrs];
}

- (void)applySnapshot:(const FlowBenchTraySnapshot *)snap {
    NSString *status = fbStringFromC(snap->status_line);
    NSString *detail = fbStringFromC(snap->detail_line);
    NSString *toggle = fbStringFromC(snap->toggle_label);
    NSString *badge = fbStringFromC(snap->badge_title);

    if (status.length > 0) {
        self.statusHeaderItem.title = status;
    }
    if (detail.length > 0) {
        self.detailItem.title = detail;
    }
    if (toggle.length > 0) {
        self.toggleSchedulerItem.title = toggle;
    }
    [self setBadgeTitle:badge];
}

- (void)refreshSnapshot {
    if (!self.snapshotCb) {
        return;
    }
    FlowBenchTraySnapshot snap;
    memset(&snap, 0, sizeof(snap));
    self.snapshotCb(self.ctx, &snap);
    [self applySnapshot:&snap];
}

- (void)menuWillOpen:(NSMenu *)menu {
    (void)menu;
    [self refreshSnapshot];
}

- (void)openConsole:(id)sender {
    (void)sender;
    if (self.actionCb) {
        self.actionCb(self.ctx, FB_TRAY_ACTION_OPEN_CONSOLE);
    }
}

- (void)copyConsoleUrl:(id)sender {
    (void)sender;
    if (self.actionCb) {
        self.actionCb(self.ctx, FB_TRAY_ACTION_COPY_URL);
    }
}

- (void)toggleScheduler:(id)sender {
    (void)sender;
    if (!self.snapshotCb || !self.actionCb) {
        return;
    }
    FlowBenchTraySnapshot snap;
    memset(&snap, 0, sizeof(snap));
    self.snapshotCb(self.ctx, &snap);
    [self applySnapshot:&snap];

    bool paused = snap.scheduler_paused != 0;
    NSString *title = fbStringFromC(snap.toggle_confirm_title);
    NSString *message = fbStringFromC(snap.toggle_confirm_message);
    NSString *confirmTitle = fbStringFromC(snap.toggle_confirm_button);
    if (title.length == 0) {
        title = paused ? @"恢复全部调度？" : @"暂停全部调度？";
    }
    if (confirmTitle.length == 0) {
        confirmTitle = paused ? @"全部恢复" : @"全部暂停";
    }

    NSAlert *alert = [[NSAlert alloc] init];
    alert.alertStyle = NSAlertStyleInformational;
    alert.messageText = title;
    alert.informativeText = message;
    NSButton *confirmButton = [alert addButtonWithTitle:confirmTitle];
    NSButton *cancelButton = [alert addButtonWithTitle:@"取消"];
    confirmButton.keyEquivalent = @"";
    cancelButton.keyEquivalent = @"\033";

#if defined(__MAC_OS_X_VERSION_MAX_ALLOWED) && __MAC_OS_X_VERSION_MAX_ALLOWED >= 140000
    if (@available(macOS 14.0, *)) {
        [NSApp activate];
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [NSApp activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
    }
#else
    [NSApp activateIgnoringOtherApps:YES];
#endif

    if ([alert runModal] == NSAlertFirstButtonReturn) {
        self.actionCb(self.ctx, paused ? FB_TRAY_ACTION_RESUME_ALL : FB_TRAY_ACTION_PAUSE_ALL);
    }
}

- (void)openLog:(id)sender {
    (void)sender;
    if (self.actionCb) {
        self.actionCb(self.ctx, FB_TRAY_ACTION_OPEN_LOG);
    }
}

- (void)quitApp:(id)sender {
    (void)sender;
    if (self.actionCb) {
        self.actionCb(self.ctx, FB_TRAY_ACTION_QUIT);
    }
}

@end

bool flowbench_macos_has_gui_session(void) {
    CFDictionaryRef dict = CGSessionCopyCurrentDictionary();
    if (!dict) {
        return false;
    }
    CFRelease(dict);
    return true;
}

void flowbench_macos_tray_update_badge(const char *badge_utf8) {
    NSString *badge = fbStringFromC(badge_utf8);
    dispatch_async(dispatch_get_main_queue(), ^{
        FlowBenchTrayController *ctrl = g_tray_controller;
        if (ctrl) {
            [ctrl setBadgeTitle:badge];
        }
    });
}

void flowbench_macos_tray_copy_to_clipboard(const char *text_utf8) {
    NSString *text = fbStringFromC(text_utf8);
    if (text.length == 0) {
        return;
    }
    void (^copyBlock)(void) = ^{
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        [pb setString:text forType:NSPasteboardTypeString];
    };
    if ([NSThread isMainThread]) {
        copyBlock();
    } else {
        dispatch_async(dispatch_get_main_queue(), copyBlock);
    }
}

void flowbench_macos_tray_stop(void) {
    atomic_store(&g_stop_requested, true);
    dispatch_async(dispatch_get_main_queue(), ^{
        FlowBenchTrayController *ctrl = g_tray_controller;
        if (ctrl && ctrl.statusItem) {
            [[NSStatusBar systemStatusBar] removeStatusItem:ctrl.statusItem];
            ctrl.statusItem = nil;
        }
        if (NSApp) {
            if ([NSApp modalWindow] != nil) {
                [NSApp abortModal];
            }
            [NSApp stop:nil];
            NSEvent *wake = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                               location:NSZeroPoint
                                          modifierFlags:0
                                              timestamp:0
                                           windowNumber:0
                                                context:nil
                                                subtype:0
                                                  data1:0
                                                  data2:0];
            if (wake) {
                [NSApp postEvent:wake atStart:YES];
            }
        }
    });
}

void flowbench_macos_tray_run(
    const uint8_t *icon_1x, size_t icon_1x_len,
    const uint8_t *icon_2x, size_t icon_2x_len,
    const uint8_t *icon_3x, size_t icon_3x_len,
    void *ctx,
    FlowBenchTraySnapshotFn snapshot_cb,
    FlowBenchTrayActionFn action_cb
) {
    @autoreleasepool {
        if (atomic_load(&g_stop_requested)) {
            return;
        }

        [NSApplication sharedApplication];
        // Accessory policy: display in the top status bar only, without a Dock icon or Cmd+Tab entry.
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];

        FlowBenchTrayController *controller = [[FlowBenchTrayController alloc] init];
        controller.ctx = ctx;
        controller.snapshotCb = snapshot_cb;
        controller.actionCb = action_cb;

        NSStatusItem *statusItem = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
        controller.statusItem = statusItem;

        NSImage *icon = fbBuildTemplateImage(icon_1x, icon_1x_len, icon_2x, icon_2x_len, icon_3x, icon_3x_len);
        NSStatusBarButton *button = statusItem.button;
        if (button) {
            button.image = icon;
            button.imagePosition = NSImageLeft;
            button.toolTip = @"FlowBench · 流工台";
        }

        NSMenu *menu = [[NSMenu alloc] initWithTitle:@"FlowBench"];
        menu.autoenablesItems = NO;
        menu.delegate = controller;

        NSMenuItem *headerItem = [[NSMenuItem alloc] initWithTitle:@"FlowBench · 运行中" action:nil keyEquivalent:@""];
        headerItem.enabled = NO;
        controller.statusHeaderItem = headerItem;
        [menu addItem:headerItem];

        NSMenuItem *detailItem = [[NSMenuItem alloc] initWithTitle:@"正在初始化…" action:nil keyEquivalent:@""];
        detailItem.enabled = NO;
        controller.detailItem = detailItem;
        [menu addItem:detailItem];

        [menu addItem:[NSMenuItem separatorItem]];

        NSMenuItem *openItem = [[NSMenuItem alloc] initWithTitle:@"打开控制台" action:@selector(openConsole:) keyEquivalent:@"o"];
        openItem.target = controller;
        [menu addItem:openItem];

        NSMenuItem *copyItem = [[NSMenuItem alloc] initWithTitle:@"复制控制台地址" action:@selector(copyConsoleUrl:) keyEquivalent:@""];
        copyItem.target = controller;
        [menu addItem:copyItem];

        [menu addItem:[NSMenuItem separatorItem]];

        NSMenuItem *toggleItem = [[NSMenuItem alloc] initWithTitle:@"暂停全部调度…" action:@selector(toggleScheduler:) keyEquivalent:@""];
        toggleItem.target = controller;
        controller.toggleSchedulerItem = toggleItem;
        [menu addItem:toggleItem];

        NSMenuItem *logItem = [[NSMenuItem alloc] initWithTitle:@"打开运行日志" action:@selector(openLog:) keyEquivalent:@""];
        logItem.target = controller;
        [menu addItem:logItem];

        [menu addItem:[NSMenuItem separatorItem]];

        NSMenuItem *quitItem = [[NSMenuItem alloc] initWithTitle:@"退出 FlowBench" action:@selector(quitApp:) keyEquivalent:@"q"];
        quitItem.target = controller;
        [menu addItem:quitItem];

        statusItem.menu = menu;
        g_tray_controller = controller;
        [controller refreshSnapshot];

        if (!atomic_load(&g_stop_requested)) {
            [NSApp run];
        }

        if (controller.statusItem) {
            [[NSStatusBar systemStatusBar] removeStatusItem:controller.statusItem];
            controller.statusItem = nil;
        }
        g_tray_controller = nil;
    }
}
