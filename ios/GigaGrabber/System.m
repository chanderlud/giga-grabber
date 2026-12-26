// What the Rust side needs from UIKit.
#import <UIKit/UIKit.h>

#import "System.h"

static UIUserInterfaceStyle interfaceStyle = UIUserInterfaceStyleUnspecified;
static CGRect keyboardFrame;
// The only window the app creates. The keyboard has windows of its own.
static UIWindow *appWindow;

// Named in Info.plist. iOS requires a scene, and iced puts its window into it.
@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>
@end

@implementation SceneDelegate
@end

static void reportInsets(void) {
    UIEdgeInsets insets = appWindow.safeAreaInsets;
    CGRect keyboard = [appWindow convertRect:keyboardFrame fromWindow:nil];
    CGRect covered = CGRectIntersection(appWindow.bounds, keyboard);
    CGFloat bottom = MAX(insets.bottom, CGRectIsNull(covered) ? 0 : covered.size.height);
    insets_changed(insets.top, insets.right, bottom, insets.left);
}

// Covers the window to learn when its safe area changes. It draws nothing and ignores touches.
@interface InsetsView : UIView
@end

@implementation InsetsView
- (void)safeAreaInsetsDidChange {
    [super safeAreaInsetsDidChange];
    reportInsets();
}
@end

void watch_insets(void) {
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center addObserverForName:UIWindowDidBecomeVisibleNotification object:nil queue:nil usingBlock:^(NSNotification *notification) {
        if (appWindow != nil) {
            return;
        }
        appWindow = notification.object;
        appWindow.overrideUserInterfaceStyle = interfaceStyle;
        InsetsView *view = [[InsetsView alloc] initWithFrame:appWindow.bounds];
        view.userInteractionEnabled = NO;
        view.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        [appWindow addSubview:view];
    }];
    [center addObserverForName:UIKeyboardWillChangeFrameNotification object:nil queue:nil usingBlock:^(NSNotification *notification) {
        keyboardFrame = [notification.userInfo[UIKeyboardFrameEndUserInfoKey] CGRectValue];
        reportInsets();
    }];
}

bool system_open_url(const char *url) {
    NSURL *link = [NSURL URLWithString:@(url)];
    if (link == nil) {
        return false;
    }
    [UIApplication.sharedApplication openURL:link options:@{} completionHandler:nil];
    return true;
}

// The status bar and the keyboard follow the style of the window.
void system_set_dark(bool dark) {
    interfaceStyle = dark ? UIUserInterfaceStyleDark : UIUserInterfaceStyleLight;
    appWindow.overrideUserInterfaceStyle = interfaceStyle;
}
