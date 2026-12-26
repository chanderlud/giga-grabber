package com.cflmstudios.gigagrabber;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

/**
 * Keeps the app running while it downloads, and shows that in a notification. The downloads
 * themselves run in Rust. All state belongs to the main thread.
 */
final class BackgroundTransfers {

    static final int ID = 1;
    private static final int INTERRUPTED_ID = 2;

    private static final String CHANNEL = "downloads";
    private static final Handler MAIN_THREAD = new Handler(Looper.getMainLooper());

    /** What Android keeps the app running for. A job from Android 14, a service before. */
    interface Holder {
        void showNotification();

        void finish();
    }

    /** What is being downloaded, or null when nothing is. */
    private static String description;
    private static Holder holder;
    /** Android has accepted a job or service that has not started yet. */
    private static boolean starting;
    /** Rust runs in this process. It does not when Android starts the app only for a job. */
    private static boolean connected;

    private BackgroundTransfers() {
    }

    static void report(Context context, String newDescription) {
        MAIN_THREAD.post(() -> {
            description = newDescription;
            connected = true;
            if (holder != null) {
                if (description == null) {
                    holder.finish();
                    holder = null;
                } else {
                    holder.showNotification();
                }
            } else if (description != null && !starting) {
                starting = start(context);
                if (starting) {
                    MainActivity.askForNotifications();
                }
            } else if (description == null && starting && Build.VERSION.SDK_INT >= 34) {
                // The job may still wait for a connection. A service always starts, and ends itself.
                context.getSystemService(JobScheduler.class).cancel(ID);
                starting = false;
            }
        });
    }

    /** Android refuses this while the app is in the background. The next report tries again. */
    private static boolean start(Context context) {
        if (Build.VERSION.SDK_INT >= 34) {
            JobInfo job = new JobInfo.Builder(ID, new ComponentName(context, TransferJob.class))
                    .setUserInitiated(true)
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                    .build();
            return context.getSystemService(JobScheduler.class).schedule(job) == JobScheduler.RESULT_SUCCESS;
        }
        try {
            context.startForegroundService(new Intent(context, TransferService.class));
            return true;
        } catch (IllegalStateException error) {
            Log.w("giga-grabber", "Cannot download in the background", error);
            return false;
        }
    }

    /** Returns whether there is still something to download. */
    static boolean started(Holder newHolder) {
        starting = false;
        if (description == null) {
            return false;
        }
        holder = newHolder;
        return true;
    }

    /** Android ended the job or service. `restarting` tells whether it starts it again by itself. */
    static void stopped(boolean restarting) {
        holder = null;
        starting = restarting;
    }

    static Notification notification(Context context) {
        return builder(context)
                .setSmallIcon(android.R.drawable.stat_sys_download)
                .setContentTitle("Downloading")
                .setContentText(description)
                .setOnlyAlertOnce(true)
                .setOngoing(true)
                .build();
    }

    /**
     * Android ends an app that was swiped away when it loses its connection, and starts only the job
     * again later. The downloads need the whole app.
     */
    static void tellAboutInterruption(Context context) {
        if (connected) {
            return;
        }
        Notification notification = builder(context)
                .setSmallIcon(android.R.drawable.stat_sys_warning)
                .setContentTitle("Downloads interrupted")
                .setContentText("Open Giga Grabber to continue them.")
                .setAutoCancel(true)
                .build();
        context.getSystemService(NotificationManager.class).notify(INTERRUPTED_ID, notification);
    }

    static void clearInterruption(Context context) {
        context.getSystemService(NotificationManager.class).cancel(INTERRUPTED_ID);
    }

    /** A notification that opens the app. */
    private static Notification.Builder builder(Context context) {
        NotificationChannel channel = new NotificationChannel(CHANNEL, "Downloads", NotificationManager.IMPORTANCE_LOW);
        context.getSystemService(NotificationManager.class).createNotificationChannel(channel);
        Intent open = context.getPackageManager().getLaunchIntentForPackage(context.getPackageName());
        return new Notification.Builder(context, CHANNEL)
                .setContentIntent(PendingIntent.getActivity(context, 0, open, PendingIntent.FLAG_IMMUTABLE));
    }
}
