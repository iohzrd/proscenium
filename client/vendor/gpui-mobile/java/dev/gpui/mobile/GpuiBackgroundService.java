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
import android.os.IBinder;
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
 */
public final class GpuiBackgroundService extends Service {

    private static final String TAG = "GpuiBackgroundService";
    private static final String CHANNEL_ID = "background";
    /** The id of the service's notification; {@code GpuiNotifications} posts with 0. */
    private static final int ID = 1;
    private static final String EXTRA_CHANNEL = "channel";
    private static final String EXTRA_TITLE = "title";
    private static final String EXTRA_TEXT = "text";

    /**
     * Start the service, or change the texts of its notification if it runs. Android
     * allows the start only while the app is on screen.
     */
    public static void start(Activity activity, String channel, String title, String text) {
        Intent intent = new Intent(activity, GpuiBackgroundService.class)
                .putExtra(EXTRA_CHANNEL, channel)
                .putExtra(EXTRA_TITLE, title)
                .putExtra(EXTRA_TEXT, text);
        activity.startForegroundService(intent);
    }

    /** Stop the service if it runs. */
    public static void stop(Activity activity) {
        activity.stopService(new Intent(activity, GpuiBackgroundService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String channel = intent == null ? null : intent.getStringExtra(EXTRA_CHANNEL);
        String title = intent == null ? null : intent.getStringExtra(EXTRA_TITLE);
        String text = intent == null ? null : intent.getStringExtra(EXTRA_TEXT);
        try {
            Notification notification = notification(
                    channel == null ? "Background" : channel, title, text);
            // The type is named from Android 14, whose constant it is; before that the
            // service takes the type of its manifest entry.
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(ID, notification);
            }
        } catch (RuntimeException e) {
            Log.e(TAG, "the service could not enter the foreground", e);
            stopSelf();
        }
        return START_NOT_STICKY;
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
