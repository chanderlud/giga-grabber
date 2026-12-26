package com.cflmstudios.gigagrabber;

import android.app.NotificationManager;
import android.app.Service;
import android.content.Intent;
import android.os.IBinder;
import android.os.PowerManager;

/** Keeps the app running before Android 14, which has no jobs for this. */
public class TransferService extends Service implements BackgroundTransfers.Holder {

    private PowerManager.WakeLock wakeLock;

    @Override
    public void onCreate() {
        super.onCreate();
        // A job keeps the device awake by itself, a service does not.
        wakeLock = getSystemService(PowerManager.class)
                .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "giga-grabber:downloads");
        wakeLock.acquire();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Android requires this even when the downloads have ended by now.
        startForeground(BackgroundTransfers.ID, BackgroundTransfers.notification(this));
        if (!BackgroundTransfers.started(this)) {
            finish();
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        wakeLock.release();
        super.onDestroy();
    }

    @Override
    public void showNotification() {
        getSystemService(NotificationManager.class)
                .notify(BackgroundTransfers.ID, BackgroundTransfers.notification(this));
    }

    @Override
    public void finish() {
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
