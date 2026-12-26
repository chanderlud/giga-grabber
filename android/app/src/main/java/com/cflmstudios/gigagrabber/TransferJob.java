package com.cflmstudios.gigagrabber;

import android.annotation.TargetApi;
import android.app.job.JobParameters;
import android.app.job.JobService;

/** A user-initiated data transfer job, which Android lets run for as long as the downloads take. */
@TargetApi(34)
public class TransferJob extends JobService implements BackgroundTransfers.Holder {

    private JobParameters parameters;

    @Override
    public boolean onStartJob(JobParameters parameters) {
        this.parameters = parameters;
        if (!BackgroundTransfers.started(this)) {
            // The downloads ended first, or Android started the app only for this job.
            BackgroundTransfers.tellAboutInterruption(this);
            return false;
        }
        showNotification();
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters parameters) {
        // For example after losing the connection. The job then starts again once there is one.
        boolean restart = parameters.getStopReason() != JobParameters.STOP_REASON_USER;
        BackgroundTransfers.stopped(restart);
        return restart;
    }

    @Override
    public void showNotification() {
        setNotification(parameters, BackgroundTransfers.ID, BackgroundTransfers.notification(this),
                JOB_END_NOTIFICATION_POLICY_REMOVE);
    }

    @Override
    public void finish() {
        jobFinished(parameters, false);
    }
}
