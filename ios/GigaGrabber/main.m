#import <Foundation/Foundation.h>

#import "System.h"

int main(void) {
    @autoreleasepool {
        NSString *support = NSSearchPathForDirectoriesInDomains(NSApplicationSupportDirectory, NSUserDomainMask, YES).firstObject;
        // Unfinished downloads are saved with their folder. iOS can move the app's files when it
        // updates the app, so that folder has to be relative to the app's home folder.
        [NSFileManager.defaultManager changeCurrentDirectoryPath:NSHomeDirectory()];
        watch_insets();
        start_app(support.fileSystemRepresentation, "Documents");
    }
    return 1;
}
