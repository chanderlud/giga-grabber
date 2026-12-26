#import <UIKit/UIKit.h>

// Implemented in src/lib.rs
void start_app(const char *data_folder, const char *download_folder);
void insets_changed(float top, float right, float bottom, float left);
void system_theme_changed(bool dark);
void shortcut_pressed(char letter);
void text_pasted(const char *text);

// Implemented in src/downloads.rs. They get the name from system_start_download.
void download_found(const char *name, int64_t received);
void all_downloads_found(void);
void download_progressed(const char *name, int64_t received);
void download_answered(const char *name, int64_t status, int64_t seconds_left, const char *file);
void download_failed(const char *name, const char *reason);
void download_stopped(const char *name);

// Reports the space covered by system bars and the keyboard to insets_changed.
void watch_insets(void);

// Called from src/lib.rs
bool system_open_url(const char *url);
void system_set_dark(bool dark);
void system_show_text_menu(float x, float y, bool has_selection);

// Called from src/downloads.rs. The last byte that is downloaded is the one before end.
void system_start_session(const char *parts_folder);
void system_start_download(const char *name, const char *url, uint64_t start, uint64_t end);
void system_stop_download(const char *name);
void system_set_downloading(bool downloading);

// Implemented in Downloads.m
@interface AppDelegate : NSObject <UIApplicationDelegate>
@end
