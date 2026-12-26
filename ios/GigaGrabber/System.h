#import <stdbool.h>

// Implemented in src/lib.rs
void start_app(const char *data_folder, const char *download_folder);
void insets_changed(float top, float right, float bottom, float left);
void system_theme_changed(bool dark);
void shortcut_pressed(char letter);
void text_pasted(const char *text);

// Reports the space covered by system bars and the keyboard to insets_changed.
void watch_insets(void);

// Called from src/lib.rs
bool system_open_url(const char *url);
void system_set_dark(bool dark);
void system_show_text_menu(float x, float y, bool has_selection);
