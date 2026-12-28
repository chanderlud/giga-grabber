// Downloads in a background session, which the system runs while the app is suspended or not running.
#import <UIKit/UIKit.h>

#import "System.h"

static NSURLSession *session;
// The delegate and everything that uses the tasks run on this queue, one at a time.
static NSOperationQueue *queue;
// Unfinished downloads by name. A task keeps its name in its description, also when the app restarts.
static NSMutableDictionary<NSString *, NSURLSessionDownloadTask *> *tasks;

// Only used on the main thread.
static void (^wakeUpHandler)(void);
static bool isDownloading;
static UIBackgroundTaskIdentifier backgroundTime;

static void endBackgroundTime(void) {
    if (backgroundTime != UIBackgroundTaskInvalid) {
        [UIApplication.sharedApplication endBackgroundTask:backgroundTime];
        backgroundTime = UIBackgroundTaskInvalid;
    }
}

// Asks for some time in the background, to hand over new downloads or to decrypt finished ones.
static void requestBackgroundTime(void) {
    if (backgroundTime == UIBackgroundTaskInvalid) {
        backgroundTime = [UIApplication.sharedApplication beginBackgroundTaskWithName:@"Downloads" expirationHandler:^{
            endBackgroundTime();
        }];
    }
}

void system_set_downloading(bool downloading) {
    dispatch_async(dispatch_get_main_queue(), ^{
        isDownloading = downloading;
        if (!downloading) {
            endBackgroundTime();
        }
    });
}

@interface Downloads : NSObject <NSURLSessionDownloadDelegate>
@end

@implementation Downloads
- (void)URLSession:(NSURLSession *)session downloadTask:(NSURLSessionDownloadTask *)task didWriteData:(int64_t)written totalBytesWritten:(int64_t)total totalBytesExpectedToWrite:(int64_t)expected {
    if (task.taskDescription != nil) {
        download_progressed(task.taskDescription.UTF8String, total);
    }
}

// The file is gone once this returns.
- (void)URLSession:(NSURLSession *)session downloadTask:(NSURLSessionDownloadTask *)task didFinishDownloadingToURL:(NSURL *)file {
    if (task.taskDescription != nil) {
        NSHTTPURLResponse *response = (NSHTTPURLResponse *)task.response;
        NSString *timeLeft = [response valueForHTTPHeaderField:@"x-mega-time-left"];
        download_answered(task.taskDescription.UTF8String, response.statusCode, timeLeft.longLongValue, file.fileSystemRepresentation);
    }
}

- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task didCompleteWithError:(NSError *)error {
    NSString *name = task.taskDescription;
    if (name == nil) {
        return;
    }
    [tasks removeObjectForKey:name];
    if (error.code == NSURLErrorCancelled && [error.domain isEqualToString:NSURLErrorDomain]) {
        download_stopped(name.UTF8String);
    } else if (error != nil) {
        download_failed(name.UTF8String, error.localizedDescription.UTF8String);
    }
}

- (void)URLSessionDidFinishEventsForBackgroundURLSession:(NSURLSession *)session {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (wakeUpHandler != nil) {
            wakeUpHandler();
            wakeUpHandler = nil;
        }
    });
}
@end

// Set by Application in System.m.
@implementation AppDelegate
// The system woke or started the app because its downloads ended.
- (void)application:(UIApplication *)application handleEventsForBackgroundURLSession:(NSString *)identifier completionHandler:(void (^)(void))handler {
    wakeUpHandler = handler;
    requestBackgroundTime();
}

- (void)applicationWillEnterForeground:(UIApplication *)application {
    endBackgroundTime();
}
@end

void system_start_session(const char *parts_folder) {
    NSURL *folder = [NSURL fileURLWithFileSystemRepresentation:parts_folder isDirectory:YES relativeToURL:nil];
    [NSFileManager.defaultManager createDirectoryAtURL:folder withIntermediateDirectories:YES attributes:nil error:nil];
    [folder setResourceValue:@YES forKey:NSURLIsExcludedFromBackupKey error:nil];

    [NSNotificationCenter.defaultCenter addObserverForName:UIApplicationDidEnterBackgroundNotification object:nil queue:nil usingBlock:^(NSNotification *notification) {
        if (isDownloading) {
            requestBackgroundTime();
        }
    }];

    tasks = [NSMutableDictionary new];
    queue = [NSOperationQueue new];
    queue.maxConcurrentOperationCount = 1;
    NSURLSessionConfiguration *configuration = [NSURLSessionConfiguration backgroundSessionConfigurationWithIdentifier:@"downloads"];
    // MEGA refuses too many connections. Devices also run only about six downloads at once in
    // total. The Simulator has neither limit.
    configuration.HTTPMaximumConnectionsPerHost = 4;
    session = [NSURLSession sessionWithConfiguration:configuration delegate:[Downloads new] delegateQueue:queue];

    [session getAllTasksWithCompletionHandler:^(NSArray<NSURLSessionTask *> *existing) {
        [queue addOperationWithBlock:^{
            for (NSURLSessionTask *task in existing) {
                bool isUnfinished = task.state == NSURLSessionTaskStateRunning || task.state == NSURLSessionTaskStateSuspended;
                if (isUnfinished && task.taskDescription != nil) {
                    tasks[task.taskDescription] = (NSURLSessionDownloadTask *)task;
                    download_found(task.taskDescription.UTF8String, task.countOfBytesReceived);
                }
            }
            all_downloads_found();
        }];
    }];
}

void system_start_download(const char *name, const char *url, uint64_t start, uint64_t end) {
    NSString *description = @(name);
    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:@(url)]];
    [request setValue:[NSString stringWithFormat:@"bytes=%llu-%llu", start, end - 1] forHTTPHeaderField:@"Range"];
    [queue addOperationWithBlock:^{
        NSURLSessionDownloadTask *task = [session downloadTaskWithRequest:request];
        task.taskDescription = description;
        task.countOfBytesClientExpectsToReceive = end - start;
        tasks[description] = task;
        [task resume];
    }];
}

void system_stop_download(const char *name) {
    NSString *description = @(name);
    [queue addOperationWithBlock:^{
        NSURLSessionDownloadTask *task = tasks[description];
        [tasks removeObjectForKey:description];
        // Without its name, the end of the task is not reported.
        task.taskDescription = nil;
        [task cancel];
    }];
}
