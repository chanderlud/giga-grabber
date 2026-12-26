// What the Rust side needs from UIKit.
#import <UIKit/UIKit.h>

#import "System.h"

static UIUserInterfaceStyle interfaceStyle = UIUserInterfaceStyleUnspecified;
static CGRect keyboardFrame;
// The only window the app creates. The keyboard has windows of its own.
static UIWindow *appWindow;
static UIEditMenuInteraction *textMenu;
static bool textIsSelected;

// Named in Info.plist. iOS requires a scene, and iced puts its window into it.
@interface SceneDelegate : UIResponder <UIWindowSceneDelegate>
@end

@implementation SceneDelegate
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    [self reportTheme:(UIWindowScene *)scene];
}

- (void)windowScene:(UIWindowScene *)scene didUpdateCoordinateSpace:(id<UICoordinateSpace>)previousSpace interfaceOrientation:(UIInterfaceOrientation)previousOrientation traitCollection:(UITraitCollection *)previousTraits {
    [self reportTheme:scene];
}

// The scene keeps the theme of the system, while the window has the theme of the app.
- (void)reportTheme:(UIWindowScene *)scene {
    system_theme_changed(scene.traitCollection.userInterfaceStyle == UIUserInterfaceStyleDark);
}
@end

// Named in Info.plist. The commands of the text menu arrive here, because iced's view does not handle them.
@interface Application : UIApplication
@end

@implementation Application
- (instancetype)init {
    self = [super init];
    if (self != nil) {
        // The application does not keep its delegate alive.
        static AppDelegate *delegate;
        delegate = [AppDelegate new];
        self.delegate = delegate;
    }
    return self;
}

- (BOOL)canPerformAction:(SEL)action withSender:(id)sender {
    if (action == @selector(cut:) || action == @selector(copy:)) {
        return textIsSelected;
    }
    if (action == @selector(paste:)) {
        return UIPasteboard.generalPasteboard.hasStrings;
    }
    return action == @selector(selectAll:) || [super canPerformAction:action withSender:sender];
}

- (void)cut:(id)sender {
    shortcut_pressed('x');
}

- (void)copy:(id)sender {
    shortcut_pressed('c');
}

// Reading the clipboard here needs no permission, because the user chose Paste.
- (void)paste:(id)sender {
    NSString *text = UIPasteboard.generalPasteboard.string;
    if (text != nil) {
        text_pasted(text.UTF8String);
    }
}

- (void)selectAll:(id)sender {
    shortcut_pressed('a');
}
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
        textMenu = [[UIEditMenuInteraction alloc] initWithDelegate:nil];
        [appWindow.rootViewController.view addInteraction:textMenu];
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

// The status bar and the keyboard follow the style of the window. Rust may call this on any thread.
void system_set_dark(bool dark) {
    dispatch_async(dispatch_get_main_queue(), ^{
        interfaceStyle = dark ? UIUserInterfaceStyleDark : UIUserInterfaceStyleLight;
        appWindow.overrideUserInterfaceStyle = interfaceStyle;
    });
}

void system_show_text_menu(float x, float y, bool has_selection) {
    textIsSelected = has_selection;
    UIEditMenuConfiguration *configuration = [UIEditMenuConfiguration configurationWithIdentifier:nil sourcePoint:CGPointMake(x, y)];
    [textMenu presentEditMenuWithConfiguration:configuration];
}
