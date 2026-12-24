// Added by Proscenium: see the README of the vendored gpui-mobile.
package dev.gpui.mobile;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.Log;

/**
 * A foreground service that does no work of its own ({@code background.rs}): while it
 * runs, Android neither freezes nor readily kills the app's process, so the native side
 * keeps running after the activity left the screen. Its notification, which Android
 * requires, says so and reopens the app when tapped.
 *
 * The native side lives in the activity's process and ends with the activity, so the
 * service is not started again after the process died, and stops when the app's task is
 * removed.
 *
 * From Android 11 a process off screen records only silence unless a foreground service
 * of the microphone type runs, one that entered the foreground while the app was on
 * screen. The app asks for that type while it records (a call, speaking on a stage), and
 * the service enters the foreground again with it, and again without it afterwards.
 */
public final class GpuiBackgroundService extends Service {

    private static final String TAG = "GpuiBackgroundService";
    private static final String CHANNEL_ID = "background";
    /** The id of the service's notification; {@code GpuiNotifications} posts with 0. */
    private static final int ID = 1;
    private static final String EXTRA_CHANNEL = "channel";
    private static final String EXTRA_TITLE = "title";
    private static final String EXTRA_TEXT = "text";
    private static final String EXTRA_MICROPHONE = "microphone";

    /**
     * The service while it is in the foreground, cleared by {@link #stop} at once: a
     * change to a running service goes to it directly, as Android 12 and later refuse
     * {@code startForegroundService} to an app that is not on screen, even for a service
     * that runs, and the app changes the type when a call ends off screen.
     */
    private static volatile GpuiBackgroundService running;

    /** Whether {@code startForeground} succeeded once since the service was created. */
    private boolean foreground;

    /**
     * Start the service, or change the texts of its notification if it runs, and with
     * {@code microphone} have it keep the microphone recording while the app is off
     * screen. Android allows the start, and the microphone, only while the app is on
     * screen.
     */
    public static void start(Activity activity, String channel, String title, String text,
            boolean microphone) {
        GpuiBackgroundService service = running;
        if (service != null) {
            new Handler(Looper.getMainLooper()).post(() -> {
                if (running == service) {
                    service.enterForeground(channel, title, text, microphone);
                } else {
                    // Stopped in the meantime. Nothing on the UI thread would catch what
                    // the start throws (the app is off screen), so it is only logged.
                    try {
                        startService(activity, channel, title, text, microphone);
                    } catch (RuntimeException e) {
                        Log.e(TAG, "the service could not be started", e);
                    }
                }
            });
            return;
        }
        startService(activity, channel, title, text, microphone);
    }

    private static void startService(Activity activity, String channel, String title,
            String text, boolean microphone) {
        Intent intent = new Intent(activity, GpuiBackgroundService.class)
                .putExtra(EXTRA_CHANNEL, channel)
                .putExtra(EXTRA_TITLE, title)
                .putExtra(EXTRA_TEXT, text)
                .putExtra(EXTRA_MICROPHONE, microphone);
        activity.startForegroundService(intent);
    }

    /** Stop the service if it runs. */
    public static void stop(Activity activity) {
        running = null;
        activity.stopService(new Intent(activity, GpuiBackgroundService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String channel = intent == null ? null : intent.getStringExtra(EXTRA_CHANNEL);
        String title = intent == null ? null : intent.getStringExtra(EXTRA_TITLE);
        String text = intent == null ? null : intent.getStringExtra(EXTRA_TEXT);
        boolean microphone = intent != null && intent.getBooleanExtra(EXTRA_MICROPHONE, false);
        enterForeground(channel, title, text, microphone);
        return START_NOT_STICKY;
    }

    /**
     * Enter the foreground with the notification of these texts, with the microphone type
     * or without it. A service that cannot use the microphone runs without it: Android 14
     * refuses the type without the RECORD_AUDIO permission, or while the app is off
     * screen. A service that never entered the foreground stops, since Android ends the
     * app when a service started with {@code startForegroundService} does not enter it in
     * time; one that did stays as it was, with the new texts.
     */
    private void enterForeground(String channel, String title, String text,
            boolean microphone) {
        Notification notification = notification(
                channel == null ? "Background" : channel, title, text);
        try {
            try {
                startForeground(notification, microphone);
            } catch (RuntimeException e) {
                if (!microphone) throw e;
                Log.w(TAG, "the service could not use the microphone", e);
                startForeground(notification, false);
            }
            foreground = true;
            running = this;
        } catch (RuntimeException e) {
            if (foreground) {
                Log.w(TAG, "the service could not enter the foreground again", e);
                getSystemService(NotificationManager.class).notify(ID, notification);
            } else {
                Log.e(TAG, "the service could not enter the foreground", e);
                stopSelf();
            }
        }
    }

    /**
     * Enter the foreground with the types the system knows. The types are named from
     * Android 10, special use from Android 14; Android 11 to 13 get the microphone or no
     * type (0, which every manifest entry allows). Before Android 11 a process off screen
     * records without a type.
     */
    private void startForeground(Notification notification, boolean microphone) {
        if (Build.VERSION.SDK_INT >= 34) {
            int type = ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE;
            if (microphone) type |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
            startForeground(ID, notification, type);
        } else if (Build.VERSION.SDK_INT >= 30) {
            startForeground(ID, notification,
                    microphone ? ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE : 0);
        } else {
            startForeground(ID, notification);
        }
    }

    @Override
    public void onDestroy() {
        if (running == this) running = null;
        super.onDestroy();
    }

    /** The app was swiped away: the activity and the native side end with its task. */
    @Override
    public void onTaskRemoved(Intent rootIntent) {
        stopSelf();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    /** The ongoing, silent notification of the service, which reopens the app. */
    private Notification notification(String channel, String title, String text) {
        NotificationManager manager = getSystemService(NotificationManager.class);
        // A channel of low importance makes no sound and does not peek. Creating a
        // channel that exists changes nothing but its name.
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL_ID, channel, NotificationManager.IMPORTANCE_LOW));
        PendingIntent onTap = null;
        Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (open != null) {
            onTap = PendingIntent.getActivity(this, 0, open,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        }
        return new Notification.Builder(this, CHANNEL_ID)
                .setSmallIcon(GpuiNotifications.smallIcon(this))
                .setContentTitle(title)
                .setContentText(text)
                .setContentIntent(onTap)
                .setOngoing(true)
                .setShowWhen(false)
                .setCategory(Notification.CATEGORY_SERVICE)
                .build();
    }
}
