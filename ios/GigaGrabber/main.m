#import <Foundation/Foundation.h>

#import "System.h"

int main(void) {
    @autoreleasepool {
        NSString *support = NSSearchPathForDirectoriesInDomains(NSApplicationSupportDirectory, NSUserDomainMask, YES).firstObject;
        NSString *documents = NSSearchPathForDirectoriesInDomains(NSDocumentDirectory, NSUserDomainMask, YES).firstObject;
        watch_insets();
        start_app(support.fileSystemRepresentation, documents.fileSystemRepresentation);
    }
    return 1;
}
