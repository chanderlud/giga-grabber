#import <stdbool.h>

// Implemented in src/lib.rs
void start_app(const char *data_folder, const char *download_folder);
void insets_changed(float top, float right, float bottom, float left);

// Reports the space covered by system bars and the keyboard to insets_changed.
void watch_insets(void);

// Called from src/lib.rs
bool system_open_url(const char *url);
void system_set_dark(bool dark);
